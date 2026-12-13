from __future__ import annotations

import codecs
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path
import posixpath
import re
from urllib.parse import unquote, urlsplit
import xml.etree.ElementTree as ET
import zipfile
import zlib

__all__ = [
    "DraftChapter",
    "EpubM4bMetadata",
    "load_epub",
    "load_story",
    "read_epub_m4b_metadata",
    "read_epub_source_language",
    "split_txt",
]

_MAX_META_BYTES = 16 * 1024 * 1024
_MAX_DOC_BYTES = 32 * 1024 * 1024
_MAX_TOTAL_EPUB_BYTES = 256 * 1024 * 1024
_MAX_COVER_BYTES = 5 * 1024 * 1024
_MAX_METADATA_EPUB_BYTES = 32 * 1024 * 1024
_MAX_COVER_WRAPPER_ATTEMPTS = 4
_MAX_COVER_IMAGE_ATTEMPTS = 8
_MAX_PDF_BYTES = 256 * 1024 * 1024
_MAX_PDF_PAGES = 5000
_MAX_PDF_TEXT_CHARS = 64 * 1024 * 1024
_MAX_HEADING_LENGTH = 100

_IDPF_OBFUSCATION = "http://www.idpf.org/2008/embedding"
_ADOBE_OBFUSCATION = "http://ns.adobe.com/pdf/enc#RC"
_ALLOWED_OBFUSCATION_ALGORITHMS = frozenset({_IDPF_OBFUSCATION, _ADOBE_OBFUSCATION})

_NON_READING_TYPES = frozenset(
    {
        "cover",
        "doc-cover",
        "toc",
        "doc-toc",
        "nav",
        "landmarks",
        "page-list",
        "loi",
        "lot",
        "copyright",
        "copyright-page",
        "doc-copyright",
        "colophon",
        "doc-colophon",
    }
)

_HTML_MEDIA_TYPES = frozenset({"application/xhtml+xml", "text/html"})
_HTML_EXTENSIONS = frozenset({".xhtml", ".html", ".htm"})
_COVER_TYPES = frozenset({"cover", "doc-cover"})
_COVER_PNG_MEDIA_TYPES = frozenset({"image/png"})
_COVER_JPEG_MEDIA_TYPES = frozenset({"image/jpeg", "image/jpg", "image/pjpeg"})
_COVER_FALLBACK_MEDIA_TYPES = frozenset({"", "application/octet-stream"})
_COVER_PNG_EXTENSIONS = frozenset({".png"})
_COVER_JPEG_EXTENSIONS = frozenset({".jpg", ".jpeg"})
_PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
_JPEG_SIGNATURE = b"\xff\xd8\xff"
_HIDDEN_STYLE_RE = re.compile(
    r"(?:^|;)\s*(?:display\s*:\s*none|visibility\s*:\s*hidden)\b", re.IGNORECASE
)
_TITLE_TYPE_PRIORITY: dict[str, int] = {
    "main": 0,
    "": 1,
    "extended": 2,
    "short": 3,
    "edition": 5,
    "collection": 6,
    "subtitle": 7,
}

_QUOTE_STARTERS = ('"', "'", "“", "”", "‘", "’", "「", "『", "《", "—", "–", "-", "*", "•")
_SENTENCE_ENDINGS = (".", "。", ",", "，", ";", "；")

_EN_NUM_WORD = (
    r"(?:one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|"
    r"fourteen|fifteen|sixteen|seventeen|eighteen|nineteen|twenty|thirty|forty|"
    r"fifty|sixty|seventy|eighty|ninety)"
    r"(?:[\s-]+(?:one|two|three|four|five|six|seven|eight|nine))?"
)
_VI_NUM_TOKEN = (
    r"(?:một|mốt|hai|ba|bốn|tư|năm|lăm|sáu|bảy|tám|chín|mười|mươi|linh|lẻ|trăm|"
    r"nghìn|ngàn|nhất|nhì)"
)

_EN_DIGIT_RE = re.compile(
    r"^(?i:chapter|part|book)\s+(?:[0-9]{1,5}|[IVXLCDM]{1,10})"
    r"(?:(?P<sep>\s*[:\-–—.·]\s*)|\s+|$)(?P<rest>.*)$"
)
_EN_WORD_RE = re.compile(
    rf"^(?i:chapter|part|book)\s+{_EN_NUM_WORD}(?:\s*[:\-–—.·]\s*.*)?$",
    re.IGNORECASE,
)
_EN_NAMED_RE = re.compile(
    r"^(?:prologue|epilogue|preface|foreword|afterword|interlude|introduction)"
    r"(?:\s*[:\-–—]\s*.*)?$",
    re.IGNORECASE,
)

_VI_DIGIT_RE = re.compile(
    r"^(?i:chương|hồi|quyển|phần|tập|tiết)\s+(?:(?i:thứ)\s+)?"
    r"(?:[0-9]{1,5}|[IVXLCDM]{1,10})"
    r"(?:(?P<sep>\s*[:\-–—.·]\s*)|\s+|$)(?P<rest>.*)$"
)
_VI_WORD_RE = re.compile(
    rf"^(?:chương|hồi|quyển|phần|tập|tiết)\s+(?:thứ\s+)?"
    rf"{_VI_NUM_TOKEN}(?:\s+{_VI_NUM_TOKEN}){{0,4}}(?:\s*[:\-–—.·]\s*.*)?$",
    re.IGNORECASE,
)
_VI_NAMED_RE = re.compile(
    r"^(?:lời tựa|lời nói đầu|mở đầu|dẫn nhập|vĩ thanh|lời kết|"
    r"ngoại truyện|phiên ngoại|phụ lục)(?:\s*[:\-–—]\s*.*)?$",
    re.IGNORECASE,
)

_ZH_NUM_RE = re.compile(
    r"^第[0-9零〇一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]{1,12}"
    r"[章回节節卷部篇集幕话話]"
    r"(?:(?:\s+|[:：、\-–—.·]\s*|[(（\[【]).*)?$"
)
_ZH_NAMED_RE = re.compile(
    r"^(?:(?:序章|序言|前言|楔子|引子|尾声|尾聲|后记|後記|番外|终章|終章|外传|外傳)"
    r"(?:(?:\s+|[:：、\-–—.·]\s*|[(（\[【]).*)?|序(?:\s*[:：]\s*.*)?)$"
)

_VOID_TAGS = frozenset(
    {
        "area",
        "base",
        "br",
        "col",
        "embed",
        "hr",
        "img",
        "input",
        "link",
        "meta",
        "param",
        "source",
        "track",
        "wbr",
    }
)
_SKIP_TAGS = frozenset({"script", "style", "noscript", "template", "head", "rt", "rp"})
_HEADING_TAGS = frozenset({"h1", "h2", "h3", "h4", "h5", "h6"})
_BLOCK_TAGS = _HEADING_TAGS | frozenset(
    {
        "address",
        "article",
        "aside",
        "blockquote",
        "dd",
        "div",
        "dl",
        "dt",
        "figcaption",
        "figure",
        "footer",
        "header",
        "hr",
        "li",
        "main",
        "nav",
        "ol",
        "p",
        "pre",
        "section",
        "table",
        "tr",
        "ul",
    }
)
_DISPLAY_NONE_RE = re.compile(r"(?:^|;)\s*display\s*:\s*none\b", re.IGNORECASE)
_XML_ENTITY_DECL_RE = re.compile(rb"<!ENTITY\b", re.IGNORECASE)
_ENTITY_DECL_RE = re.compile(r"<!ENTITY\b", re.IGNORECASE)
_WHITESPACE_RE = re.compile(r"[ \t\r\n]+")
_DC_NAMESPACE = "http://purl.org/dc/elements/1.1/"
_LANG_TAG_RE = re.compile(r"[a-z]{2,3}(?:-[a-z0-9]{1,8})*")
_IGNORED_LANGUAGES = frozenset({"und", "zxx", "mul", "mis", "na", "nil", "xx", "xxx", "zz"})


@dataclass(frozen=True, slots=True)
class DraftChapter:
    title: str
    text: str
    included: bool = True


@dataclass(frozen=True, slots=True)
class EpubM4bMetadata:
    """Bounded optional book title and cover art extracted from an EPUB archive."""

    title: str | None = None
    cover: bytes | None = None


@dataclass(frozen=True, slots=True)
class _ManifestItem:
    href: str
    media_type: str
    properties: frozenset[str]


@dataclass(frozen=True, slots=True)
class _ParsedOpf:
    manifest: dict[str, _ManifestItem]
    manifest_items: tuple[_ManifestItem, ...]
    manifest_by_href: dict[str, _ManifestItem]
    spine_items: list[tuple[str, bool]]
    ncx_id: str | None
    guide_non_reading: set[str]
    guide_cover_hrefs: tuple[str, ...]
    meta_cover_refs: tuple[str, ...]
    book_title: str | None
    source_language: str | None


def load_story(path: Path, encoding: str | None = None) -> list[DraftChapter]:
    story_path = Path(path)
    if not story_path.is_file():
        raise ValueError(f"Story file not found: {story_path}")

    suffix = story_path.suffix.lower()
    if suffix == ".txt":
        raw = story_path.read_bytes()
        text = _decode_txt_bytes(raw, encoding=encoding)
        return split_txt(text)

    if suffix in ('.epub', '.pdf'):
        if encoding is not None:
            raise ValueError("The encoding parameter is only supported for TXT files")
        return _load_epub(story_path)[0] if suffix == '.epub' else _load_pdf(story_path)

    raise ValueError(f"Unsupported story format: {story_path.suffix or '<none>'}")


def load_epub(path: Path) -> tuple[list[DraftChapter], str | None]:
    epub_path = Path(path)
    if not epub_path.is_file():
        raise ValueError(f"Story file not found: {epub_path}")
    if epub_path.suffix.lower() != ".epub":
        raise ValueError(f"Expected an .epub file: {epub_path}")
    return _load_epub(epub_path)


def read_epub_source_language(path: Path) -> str | None:
    """Read the bounded EPUB package metadata without opening any chapter or cover entries."""
    try:
        with zipfile.ZipFile(path, "r") as zf:
            reader = _BudgetedEpubReader(zf, _MAX_METADATA_EPUB_BYTES)
            _, opf_path, opf_bytes = _read_epub_package_header(reader)
            return _parse_opf_document(
                opf_bytes, posixpath.dirname(opf_path), strict_paths=False
            ).source_language
    except (ValueError, OSError, zipfile.BadZipFile, EOFError, RuntimeError, zlib.error, LookupError):
        return None


def read_epub_m4b_metadata(path: Path, *, include_cover: bool = True) -> EpubM4bMetadata:
    """Safely read bounded title and optional JPEG/PNG cover from an EPUB for M4B export."""
    try:
        epub_path = Path(path)
        if not epub_path.is_file():
            return EpubM4bMetadata()
        total_budget = min(_MAX_TOTAL_EPUB_BYTES, _MAX_METADATA_EPUB_BYTES)
        with zipfile.ZipFile(epub_path, "r") as zf:
            reader = _BudgetedEpubReader(zf, total_budget)
            obfuscated_paths, opf_path, opf_bytes = _read_epub_package_header(reader)
            opf_dir = posixpath.dirname(opf_path)
            parsed = _parse_opf_document(opf_bytes, opf_dir, strict_paths=False)
            if not include_cover:
                return EpubM4bMetadata(title=parsed.book_title, cover=None)
            cover = _discover_epub_cover(reader, obfuscated_paths, opf_dir, parsed)
            return EpubM4bMetadata(title=parsed.book_title, cover=cover)
    except (ValueError, OSError, zipfile.BadZipFile, EOFError, RuntimeError, zlib.error):
        return EpubM4bMetadata()

def _load_pdf(path: Path) -> list[DraftChapter]:
    from pypdf import PdfReader
    from pypdf.errors import PyPdfError

    if path.stat().st_size > _MAX_PDF_BYTES:
        raise ValueError(f"PDF exceeds the size limit: {path}")

    try:
        reader = PdfReader(path, strict=False)
        if reader.is_encrypted:
            raise ValueError(
                "PDF is password-protected; remove the password or export an unprotected copy"
            )
        page_count = len(reader.pages)
        if page_count == 0:
            raise ValueError(f"PDF has no readable pages: {path}")
        if page_count > _MAX_PDF_PAGES:
            raise ValueError(f"PDF has too many pages ({page_count} > {_MAX_PDF_PAGES})")

        texts: list[str] = []
        total_chars = 0
        for page in reader.pages:
            page_text = page.extract_text() or ""
            if not page_text.strip():
                continue
            total_chars += len(page_text)
            if total_chars > _MAX_PDF_TEXT_CHARS:
                raise ValueError("PDF text content exceeds the safety limit")
            texts.append(page_text)
    except PyPdfError as exc:
        raise ValueError(f"Invalid or malformed PDF: {path}") from exc
    except OSError as exc:
        raise ValueError(f"Failed to read PDF: {path}") from exc

    if not texts:
        raise ValueError(
            "PDF contains no extractable text (image-only/scanned PDFs are not supported; OCR is not available)"
        )
    return split_txt("\n\n".join(texts))

def split_txt(text: str) -> list[DraftChapter]:
    normalized = text.removeprefix("\ufeff").replace("\r\n", "\n").replace("\r", "\n")
    if not normalized.strip():
        raise ValueError("Story text is empty")

    lines = normalized.split("\n")
    heading_indices = [idx for idx, line in enumerate(lines) if _is_chapter_heading(line)]
    if not heading_indices:
        return [DraftChapter(title="Full Text", text=normalized.strip("\n"), included=True)]

    chapters: list[DraftChapter] = []
    first_heading = heading_indices[0]
    if first_heading > 0:
        front_text = "\n".join(lines[:first_heading]).strip("\n")
        if front_text.strip():
            chapters.append(DraftChapter(title="Front Matter", text=front_text, included=True))

    for pos, start_idx in enumerate(heading_indices):
        end_idx = heading_indices[pos + 1] if pos + 1 < len(heading_indices) else len(lines)
        title = _WHITESPACE_RE.sub(" ", lines[start_idx]).strip()
        chunk_text = "\n".join(lines[start_idx:end_idx]).strip("\n")
        chapters.append(DraftChapter(title=title, text=chunk_text, included=True))

    return chapters


def _decode_txt_bytes(raw: bytes, encoding: str | None = None) -> str:
    if encoding is not None:
        cleaned_encoding = encoding.strip()
        if not cleaned_encoding:
            raise ValueError("Encoding cannot be empty")
        try:
            return raw.decode(cleaned_encoding, errors="strict")
        except (UnicodeDecodeError, LookupError) as exc:
            raise ValueError(f"Failed to decode TXT with encoding {cleaned_encoding!r}") from exc

    if raw.startswith((codecs.BOM_UTF32_LE, codecs.BOM_UTF32_BE)):
        target_encoding = "utf-32"
    elif raw.startswith(codecs.BOM_UTF8):
        target_encoding = "utf-8-sig"
    elif raw.startswith((codecs.BOM_UTF16_LE, codecs.BOM_UTF16_BE)):
        target_encoding = "utf-16"
    else:
        target_encoding = "utf-8"

    try:
        return raw.decode(target_encoding, errors="strict")
    except UnicodeDecodeError as exc:
        raise ValueError(f"Failed to decode TXT strictly as {target_encoding}") from exc


def _is_chapter_heading(raw_line: str) -> bool:
    line = raw_line.strip()
    if not line or len(line) > _MAX_HEADING_LENGTH:
        return False
    if line.startswith(_QUOTE_STARTERS):
        return False

    for pattern in (_EN_DIGIT_RE, _VI_DIGIT_RE):
        match = pattern.match(line)
        if match:
            sep = match.group("sep")
            rest = match.group("rest").strip()
            if not rest:
                return not line.endswith((",", "，", ";", "；", "。"))
            if rest.endswith((",", "，", ";", "；", "。")):
                return False
            if not sep and (rest[0].islower() or rest.endswith(".")):
                return False
            return True

    for pattern in (_EN_WORD_RE, _EN_NAMED_RE, _VI_WORD_RE, _VI_NAMED_RE, _ZH_NUM_RE, _ZH_NAMED_RE):
        if pattern.match(line):
            return not line.endswith(_SENTENCE_ENDINGS)

    return False


class _BudgetedEpubReader:
    """Read ZIP archive entries within per-member and cumulative uncompressed byte limits."""

    def __init__(self, zf: zipfile.ZipFile, total_limit: int) -> None:
        self.zf = zf
        self.members = _index_zip_members(zf)
        self.total_limit = total_limit
        self.total_read = 0

    def read(self, info: zipfile.ZipInfo, max_bytes: int) -> bytes:
        remaining = self.total_limit - self.total_read
        if remaining <= 0 or (info.file_size <= max_bytes and info.file_size > remaining):
            raise ValueError("EPUB uncompressed content exceeds safety limit")
        limit = min(max_bytes, remaining)
        try:
            data = _read_member_bytes(self.zf, info, limit)
        except ValueError as exc:
            if "exceeds uncompressed limit" in str(exc):
                self.total_read += limit + 1
            if limit < max_bytes and "exceeds" in str(exc):
                raise ValueError("EPUB uncompressed content exceeds safety limit") from exc
            raise
        self.total_read += len(data)
        if self.total_read > self.total_limit:
            raise ValueError("EPUB uncompressed content exceeds safety limit")
        return data


def _read_epub_package_header(reader: _BudgetedEpubReader) -> tuple[set[str], str, bytes]:
    for drm_marker in ("META-INF/rights.xml", "META-INF/sinf.xml", "META-INF/license.lcpl"):
        if drm_marker in reader.members:
            raise ValueError(f"DRM-protected EPUB is not supported ({drm_marker})")

    obfuscated_paths: set[str] = set()
    if "META-INF/encryption.xml" in reader.members:
        enc_bytes = reader.read(reader.members["META-INF/encryption.xml"], _MAX_META_BYTES)
        obfuscated_paths = _parse_encryption_xml(enc_bytes)

    if "META-INF/container.xml" not in reader.members:
        raise ValueError("Invalid EPUB: missing META-INF/container.xml")
    container_bytes = reader.read(reader.members["META-INF/container.xml"], _MAX_META_BYTES)
    opf_path = _parse_container_xml(container_bytes)

    if opf_path in obfuscated_paths or opf_path not in reader.members:
        raise ValueError(f"EPUB package document unavailable or encrypted: {opf_path}")
    opf_bytes = reader.read(reader.members[opf_path], _MAX_META_BYTES)
    return obfuscated_paths, opf_path, opf_bytes


def _load_epub(path: Path) -> tuple[list[DraftChapter], str | None]:
    try:
        zf_ctx = zipfile.ZipFile(path, "r")
    except (zipfile.BadZipFile, OSError) as exc:
        raise ValueError(f"Invalid EPUB archive: {path}") from exc

    with zf_ctx as zf:
        reader = _BudgetedEpubReader(zf, _MAX_TOTAL_EPUB_BYTES)
        members = reader.members
        obfuscated_paths, opf_path, opf_bytes = _read_epub_package_header(reader)

        opf_dir = posixpath.dirname(opf_path)
        manifest, spine_items, ncx_id, guide_non_reading, source_language = _parse_opf_xml(
            opf_bytes, opf_dir
        )

        nav_titles: dict[str, str] = {}
        nav_non_reading: set[str] = set()
        nav_items = [item for item in manifest.values() if "nav" in item.properties]
        seen_nav: set[str] = set()
        for nav_item in nav_items:
            if nav_item.href in seen_nav:
                continue
            seen_nav.add(nav_item.href)
            if nav_item.href in obfuscated_paths or nav_item.href not in members:
                raise ValueError(f"EPUB navigation document unavailable or encrypted: {nav_item.href}")
            nav_bytes = reader.read(members[nav_item.href], _MAX_META_BYTES)
            parsed_titles, parsed_non_reading, _ = _parse_nav_document(
                nav_bytes, posixpath.dirname(nav_item.href)
            )
            for href, title in parsed_titles.items():
                nav_titles.setdefault(href, title)
            nav_non_reading.update(parsed_non_reading)

        ncx_titles: dict[str, str] = {}
        ncx_item = manifest.get(ncx_id) if ncx_id else None
        if ncx_item is None:
            ncx_item = next(
                (item for item in manifest.values() if item.media_type == "application/x-dtbncx+xml"),
                None,
            )
        if ncx_item is not None and ncx_item.href in members:
            if ncx_item.href in obfuscated_paths:
                raise ValueError(f"EPUB NCX document is encrypted: {ncx_item.href}")
            ncx_bytes = reader.read(members[ncx_item.href], _MAX_META_BYTES)
            ncx_titles = _parse_ncx_xml(ncx_bytes, posixpath.dirname(ncx_item.href))

        non_reading_paths = guide_non_reading | nav_non_reading
        chapters: list[DraftChapter] = []

        for idref, nonlinear in spine_items:
            item = manifest.get(idref)
            if item is None:
                raise ValueError(f"EPUB spine references missing manifest item: {idref}")
            if item.href in obfuscated_paths:
                raise ValueError(f"EPUB content file is encrypted/obfuscated: {item.href}")
            if item.properties & _NON_READING_TYPES:
                continue
            if item.href in non_reading_paths:
                continue
            if not _is_html_item(item):
                continue
            if item.href not in members:
                raise ValueError(f"EPUB spine item missing from archive: {item.href}")

            doc_bytes = reader.read(members[item.href], _MAX_DOC_BYTES)

            doc_text = _decode_txt_bytes(doc_bytes)
            extracted_text, first_heading, head_title, doc_non_reading = _extract_html_content(
                doc_text
            )
            if doc_non_reading or not extracted_text:
                continue

            chapter_title = (
                nav_titles.get(item.href)
                or ncx_titles.get(item.href)
                or first_heading
                or head_title
                or f"Section {len(chapters) + 1}"
            )
            chapters.append(
                DraftChapter(title=chapter_title, text=extracted_text, included=not nonlinear)
            )

    if not chapters:
        raise ValueError("EPUB contains no readable chapters")
    if not any(chapter.included for chapter in chapters):
        # Degenerate spine (every item linear="no"): import whole rather than yield nothing to read.
        chapters = [DraftChapter(c.title, c.text) for c in chapters]
    return chapters, source_language


def _index_zip_members(zf: zipfile.ZipFile) -> dict[str, zipfile.ZipInfo]:
    members: dict[str, zipfile.ZipInfo] = {}
    for info in zf.infolist():
        if info.is_dir():
            continue
        raw_name = info.filename
        if "\\" in raw_name or raw_name.startswith("/") or "\x00" in raw_name:
            raise ValueError(f"Unsafe archive member path: {raw_name!r}")
        normalized = posixpath.normpath(raw_name)
        if normalized in ("", ".") or normalized == ".." or normalized.startswith("../"):
            raise ValueError(f"Unsafe archive member path: {raw_name!r}")
        members[normalized] = info
    return members


def _read_member_bytes(zf: zipfile.ZipFile, info: zipfile.ZipInfo, limit: int) -> bytes:
    if info.flag_bits & 0x1:
        raise ValueError(f"Encrypted ZIP entry is not supported: {info.filename}")
    if info.file_size > limit:
        raise ValueError(f"Archive member exceeds size limit: {info.filename}")
    try:
        with zf.open(info, "r") as handle:
            data = handle.read(limit + 1)
    except (RuntimeError, zipfile.BadZipFile, EOFError, zlib.error, NotImplementedError) as exc:
        raise ValueError(f"Failed to read encrypted or invalid ZIP entry: {info.filename}") from exc
    if len(data) > limit:
        raise ValueError(f"Archive member exceeds uncompressed limit: {info.filename}")
    return data


def _parse_xml_bytes(data: bytes, label: str) -> ET.Element:
    if _has_entity_declaration(data):
        raise ValueError(f"Unsafe XML entity declaration in {label}")
    try:
        return ET.fromstring(data)
    except ET.ParseError as exc:
        raise ValueError(f"Malformed XML in {label}") from exc


def _has_entity_declaration(data: bytes) -> bool:
    if _XML_ENTITY_DECL_RE.search(data):
        return True
    if b"\x00" not in data:
        return False
    for encoding in ("utf-16", "utf-16-le", "utf-16-be"):
        try:
            text = data.decode(encoding)
        except UnicodeError:
            continue
        if _ENTITY_DECL_RE.search(text):
            return True
    return False


def _local_name(tag: str) -> str:
    return tag.split("}", 1)[1] if "}" in tag else tag


def _resolve_archive_path(base_dir: str, raw_href: str, *, allow_external: bool = False) -> str | None:
    stripped = raw_href.strip()
    if not stripped:
        return None
    parts = urlsplit(stripped)
    if parts.scheme or parts.netloc:
        if allow_external:
            return None
        raise ValueError(f"Remote or external EPUB URI is not allowed: {raw_href!r}")

    path_part = unquote(parts.path)
    if not path_part:
        return None
    if "\\" in path_part or "\x00" in path_part or path_part.startswith("/"):
        raise ValueError(f"Unsafe EPUB path reference: {raw_href!r}")

    joined = posixpath.join(base_dir, path_part) if base_dir else path_part
    normalized = posixpath.normpath(joined)
    if normalized in ("", ".") or normalized == ".." or normalized.startswith("../"):
        raise ValueError(f"Path escapes EPUB archive root: {raw_href!r}")
    return normalized


def _parse_encryption_xml(data: bytes) -> set[str]:
    root = _parse_xml_bytes(data, "META-INF/encryption.xml")
    obfuscated: set[str] = set()
    for elem in root.iter():
        if _local_name(elem.tag) != "EncryptedData":
            continue
        algorithm = ""
        uri = ""
        for child in elem.iter():
            name = _local_name(child.tag)
            if name == "EncryptionMethod":
                algorithm = (child.attrib.get("Algorithm") or "").strip()
            elif name == "CipherReference":
                uri = (child.attrib.get("URI") or "").strip()

        if algorithm not in _ALLOWED_OBFUSCATION_ALGORITHMS:
            raise ValueError(f"Encrypted EPUB content is not supported ({algorithm or 'unknown'})")
        resolved = _resolve_archive_path("", uri)
        if resolved is not None:
            obfuscated.add(resolved)
    return obfuscated


def _parse_container_xml(data: bytes) -> str:
    root = _parse_xml_bytes(data, "META-INF/container.xml")
    fallback_path: str | None = None
    for elem in root.iter():
        if _local_name(elem.tag) != "rootfile":
            continue
        full_path = elem.attrib.get("full-path", "").strip()
        if not full_path:
            continue
        media_type = elem.attrib.get("media-type", "").strip().lower()
        resolved = _resolve_archive_path("", full_path)
        if resolved is None:
            continue
        if media_type == "application/oebps-package+xml":
            return resolved
        if fallback_path is None:
            fallback_path = resolved

    if fallback_path is not None:
        return fallback_path
    raise ValueError("Invalid EPUB container.xml: missing OPF rootfile")


def _safe_resolve_optional_path(base_dir: str, raw_href: str) -> str | None:
    try:
        return _resolve_archive_path(base_dir, raw_href, allow_external=True)
    except ValueError:
        return None


def _clean_epub_metadata_text(raw: str) -> str:
    cleaned = "".join(ch if ord(ch) >= 32 and ord(ch) != 127 else " " for ch in raw)
    return " ".join(cleaned.split())


_MAX_DISPLAY_SEQ_DIGITS = 9
_DEFAULT_DISPLAY_SEQ = 10**_MAX_DISPLAY_SEQ_DIGITS


def _parse_optional_display_seq(raw: str) -> int | None:
    if not raw or not raw.isascii() or not raw.isdigit():
        return None
    normalized = raw.lstrip("0") or "0"
    if len(normalized) > _MAX_DISPLAY_SEQ_DIGITS:
        return None
    return int(normalized)


def _select_book_title(
    raw_titles: list[tuple[str, str, int]],
    title_types: dict[str, str],
    display_seqs: dict[str, int],
) -> str | None:
    if not raw_titles:
        return None
    best_key: tuple[int, int, int] | None = None
    best_title: str | None = None
    for title_id, text, doc_idx in raw_titles:
        title_type = title_types.get(title_id, "") if title_id else ""
        priority = _TITLE_TYPE_PRIORITY.get(title_type, 4)
        seq = display_seqs.get(title_id, _DEFAULT_DISPLAY_SEQ) if title_id else _DEFAULT_DISPLAY_SEQ
        key = (priority, seq, doc_idx)
        if best_key is None or key < best_key:
            best_key = key
            best_title = text
    return best_title


def _parse_opf_document(data: bytes, opf_dir: str, *, strict_paths: bool) -> _ParsedOpf:
    root = _parse_xml_bytes(data, "OPF package")
    manifest: dict[str, _ManifestItem] = {}
    manifest_items: list[_ManifestItem] = []
    manifest_by_href: dict[str, _ManifestItem] = {}
    spine_items: list[tuple[str, bool]] = []
    ncx_id: str | None = None
    guide_non_reading: set[str] = set()
    guide_cover_hrefs: list[str] = []
    meta_cover_refs: list[str] = []
    languages: list[str] = []
    raw_titles: list[tuple[str, str, int]] = []
    title_types: dict[str, str] = {}
    display_seqs: dict[str, int] = {}

    for elem in root:
        section = _local_name(elem.tag)
        if section == "manifest":
            for child in elem:
                if _local_name(child.tag) != "item":
                    continue
                item_id = child.attrib.get("id", "").strip()
                raw_href = child.attrib.get("href", "").strip()
                if not raw_href:
                    continue
                if strict_paths:
                    if not item_id:
                        continue
                    resolved = _resolve_archive_path(opf_dir, raw_href)
                else:
                    resolved = _safe_resolve_optional_path(opf_dir, raw_href)
                if resolved is None:
                    continue
                media_type = child.attrib.get("media-type", "").strip().lower()
                props = frozenset(child.attrib.get("properties", "").lower().split())
                item = _ManifestItem(href=resolved, media_type=media_type, properties=props)
                manifest_items.append(item)
                if item_id:
                    manifest[item_id] = item
                existing = manifest_by_href.get(resolved)
                if existing is None or (not existing.media_type and media_type):
                    manifest_by_href[resolved] = item
        elif section == "spine":
            raw_toc = elem.attrib.get("toc", "").strip()
            ncx_id = raw_toc or None
            for child in elem:
                if _local_name(child.tag) != "itemref":
                    continue
                idref = child.attrib.get("idref", "").strip()
                if idref:
                    spine_items.append(
                        (idref, child.attrib.get("linear", "").strip().lower() == "no")
                    )
        elif section == "guide":
            for child in elem:
                if _local_name(child.tag) != "reference":
                    continue
                ref_type = child.attrib.get("type", "").strip().lower()
                raw_href = child.attrib.get("href", "").strip()
                if ref_type in _NON_READING_TYPES and raw_href:
                    resolved = (
                        _resolve_archive_path(opf_dir, raw_href, allow_external=True)
                        if strict_paths
                        else _safe_resolve_optional_path(opf_dir, raw_href)
                    )
                    if resolved is not None:
                        guide_non_reading.add(resolved)
                        if ref_type in _COVER_TYPES and resolved not in guide_cover_hrefs:
                            guide_cover_hrefs.append(resolved)
        elif section == "metadata":
            meta_nodes: list[ET.Element] = []
            for child in elem:
                if _local_name(child.tag) in ("dc-metadata", "x-metadata"):
                    meta_nodes.extend(child)
                else:
                    meta_nodes.append(child)
            for child in meta_nodes:
                child_name = _local_name(child.tag)
                ns = (
                    child.tag[1:].split("}", 1)[0]
                    if child.tag.startswith("{") and "}" in child.tag
                    else ""
                )
                if child_name == "language":
                    if ns and ns != _DC_NAMESPACE:
                        continue
                    cleaned = "".join(child.itertext()).replace("_", "-").strip().lower()
                    if not cleaned or not _LANG_TAG_RE.fullmatch(cleaned):
                        continue
                    primary = cleaned.split("-", 1)[0]
                    if cleaned in _IGNORED_LANGUAGES or primary in _IGNORED_LANGUAGES:
                        continue
                    if cleaned not in languages:
                        languages.append(cleaned)
                elif child_name == "title":
                    if ns and ns != _DC_NAMESPACE:
                        continue
                    cleaned_title = _clean_epub_metadata_text("".join(child.itertext()))
                    if cleaned_title:
                        title_id = (
                            child.attrib.get("id")
                            or child.attrib.get("{http://www.w3.org/XML/1998/namespace}id")
                            or ""
                        ).strip()
                        raw_titles.append((title_id, cleaned_title, len(raw_titles)))
                elif child_name == "meta":
                    meta_name = (child.attrib.get("name") or "").strip().lower()
                    if meta_name == "cover":
                        meta_content = (child.attrib.get("content") or "").strip()
                        if meta_content and meta_content not in meta_cover_refs:
                            meta_cover_refs.append(meta_content)
                    refines = (child.attrib.get("refines") or "").strip()
                    prop = (child.attrib.get("property") or "").strip().lower()
                    if refines.startswith("#") and len(refines) > 1 and prop:
                        ref_id = refines[1:].strip()
                        if ref_id:
                            val = _clean_epub_metadata_text("".join(child.itertext())).lower()
                            if prop == "title-type" and val:
                                title_types.setdefault(ref_id, val)
                            elif prop == "display-seq":
                                seq = _parse_optional_display_seq(val)
                                if seq is not None:
                                    display_seqs.setdefault(ref_id, seq)

    source_language: str | None = None
    if languages and len({lang.split("-", 1)[0] for lang in languages}) == 1:
        source_language = languages[0]

    return _ParsedOpf(
        manifest=manifest,
        manifest_items=tuple(manifest_items),
        manifest_by_href=manifest_by_href,
        spine_items=spine_items,
        ncx_id=ncx_id,
        guide_non_reading=guide_non_reading,
        guide_cover_hrefs=tuple(guide_cover_hrefs),
        meta_cover_refs=tuple(meta_cover_refs),
        book_title=_select_book_title(raw_titles, title_types, display_seqs),
        source_language=source_language,
    )


def _parse_opf_xml(
    data: bytes, opf_dir: str
) -> tuple[dict[str, _ManifestItem], list[tuple[str, bool]], str | None, set[str], str | None]:
    parsed = _parse_opf_document(data, opf_dir, strict_paths=True)
    if not parsed.spine_items:
        raise ValueError("Invalid EPUB: empty spine")
    return (
        parsed.manifest,
        parsed.spine_items,
        parsed.ncx_id,
        parsed.guide_non_reading,
        parsed.source_language,
    )


class _NavHtmlParser(HTMLParser):
    def __init__(self, base_dir: str, *, skip_invalid_refs: bool = False) -> None:
        super().__init__(convert_charrefs=True)
        self._base_dir = base_dir
        self._skip_invalid_refs = skip_invalid_refs
        self._nav_stack: list[str] = []
        self._in_link = False
        self._link_href = ""
        self._link_types: frozenset[str] = frozenset()
        self._link_text_parts: list[str] = []
        self.toc_links: list[tuple[str, str, str, bool]] = []
        self.non_reading_paths: set[str] = set()
        self.cover_paths: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag_l = tag.lower()
        attr_map = {k.lower(): (v or "") for k, v in attrs}
        if tag_l == "nav":
            types = set(attr_map.get("epub:type", "").lower().split())
            types.update(attr_map.get("type", "").lower().split())
            types.update(attr_map.get("role", "").lower().split())
            if "toc" in types or "doc-toc" in types:
                kind = "toc"
            elif "landmarks" in types:
                kind = "landmarks"
            elif types & _NON_READING_TYPES:
                kind = "other"
            else:
                kind = "fallback_toc"
            self._nav_stack.append(kind)
            return

        if tag_l == "a" and self._nav_stack:
            self._in_link = True
            self._link_href = attr_map.get("href", "").strip()
            link_types = set(attr_map.get("epub:type", "").lower().split())
            link_types.update(attr_map.get("role", "").lower().split())
            self._link_types = frozenset(link_types)
            self._link_text_parts = []

    def handle_data(self, data: str) -> None:
        if self._in_link:
            self._link_text_parts.append(data)

    def handle_endtag(self, tag: str) -> None:
        tag_l = tag.lower()
        if tag_l == "a" and self._in_link:
            self._in_link = False
            nav_kind = self._nav_stack[-1] if self._nav_stack else ""
            raw_href = self._link_href
            if raw_href:
                resolved = (
                    _safe_resolve_optional_path(self._base_dir, raw_href)
                    if self._skip_invalid_refs
                    else _resolve_archive_path(self._base_dir, raw_href, allow_external=True)
                )
                if resolved is not None:
                    if nav_kind == "landmarks":
                        if self._link_types & _NON_READING_TYPES:
                            self.non_reading_paths.add(resolved)
                        if self._link_types & _COVER_TYPES and resolved not in self.cover_paths:
                            self.cover_paths.append(resolved)
                    elif nav_kind in ("toc", "fallback_toc"):
                        label = _WHITESPACE_RE.sub(" ", "".join(self._link_text_parts)).strip()
                        if label:
                            has_fragment = "#" in raw_href
                            self.toc_links.append(
                                (resolved, label, nav_kind, has_fragment)
                            )
            return

        if tag_l == "nav" and self._nav_stack:
            self._nav_stack.pop()


def _parse_nav_document(
    data: bytes, base_dir: str, *, skip_invalid_refs: bool = False
) -> tuple[dict[str, str], set[str], tuple[str, ...]]:
    text = _decode_txt_bytes(data)
    parser = _NavHtmlParser(base_dir, skip_invalid_refs=skip_invalid_refs)
    parser.feed(text)
    parser.close()

    explicit_toc = [item for item in parser.toc_links if item[2] == "toc"]
    chosen = explicit_toc if explicit_toc else parser.toc_links

    exact_titles: dict[str, str] = {}
    first_titles: dict[str, str] = {}
    for resolved, label, _kind, has_fragment in chosen:
        first_titles.setdefault(resolved, label)
        if not has_fragment:
            exact_titles.setdefault(resolved, label)

    merged: dict[str, str] = dict(first_titles)
    merged.update(exact_titles)
    return merged, parser.non_reading_paths, tuple(parser.cover_paths)


class _CoverWrapperHtmlParser(HTMLParser):
    """Extract ordered image references from an explicit cover XHTML wrapper."""

    def __init__(self, base_dir: str) -> None:
        super().__init__(convert_charrefs=True)
        self._base_dir = base_dir
        self._stack: list[tuple[str, bool]] = []
        self._skip_depth = 0
        self.image_paths: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag_l = tag.lower()
        attr_map = {k.lower(): (v or "") for k, v in attrs}
        is_hidden = "hidden" in attr_map or bool(_HIDDEN_STYLE_RE.search(attr_map.get("style", "")))

        if tag_l == "img":
            if self._skip_depth == 0 and not is_hidden:
                raw_src = attr_map.get("src", "").strip()
                if not raw_src:
                    srcset = attr_map.get("srcset", "").strip()
                    if srcset:
                        first_candidate = srcset.split(",", 1)[0].strip()
                        raw_src = first_candidate.split(None, 1)[0] if first_candidate else ""
                self._record_image_ref(raw_src)
            return

        if tag_l == "image":
            if self._skip_depth == 0 and not is_hidden:
                raw_href = (
                    attr_map.get("xlink:href")
                    or attr_map.get("href")
                    or next((v for k, v in attr_map.items() if k.endswith(":href") and v), "")
                ).strip()
                self._record_image_ref(raw_href)
            return

        if tag_l in _VOID_TAGS:
            return

        skipped = tag_l in _SKIP_TAGS or is_hidden
        self._stack.append((tag_l, skipped))
        if skipped:
            self._skip_depth += 1

    def handle_endtag(self, tag: str) -> None:
        tag_l = tag.lower()
        for idx in range(len(self._stack) - 1, -1, -1):
            if self._stack[idx][0] == tag_l:
                while len(self._stack) > idx:
                    _, popped_skipped = self._stack.pop()
                    if popped_skipped:
                        self._skip_depth -= 1
                return

    def _record_image_ref(self, raw_ref: str) -> None:
        if not raw_ref:
            return
        resolved = _safe_resolve_optional_path(self._base_dir, raw_ref)
        if resolved is not None and resolved not in self.image_paths:
            self.image_paths.append(resolved)


def _expected_cover_format(href: str, media_type: str) -> str | None:
    mt = media_type.strip().lower()
    if mt in _COVER_PNG_MEDIA_TYPES:
        return "png"
    if mt in _COVER_JPEG_MEDIA_TYPES:
        return "jpeg"
    if mt in _COVER_FALLBACK_MEDIA_TYPES:
        ext = posixpath.splitext(href)[1].lower()
        if ext in _COVER_PNG_EXTENSIONS:
            return "png"
        if ext in _COVER_JPEG_EXTENSIONS:
            return "jpeg"
    return None


def _matches_cover_signature(data: bytes, expected_format: str) -> bool:
    if expected_format == "png":
        return data.startswith(_PNG_SIGNATURE) and len(data) > len(_PNG_SIGNATURE)
    if expected_format == "jpeg":
        return data.startswith(_JPEG_SIGNATURE) and len(data) >= 4
    return False


def _is_html_path(href: str, item: _ManifestItem | None = None) -> bool:
    if item is not None:
        return _is_html_item(item)
    return posixpath.splitext(href)[1].lower() in _HTML_EXTENSIONS


def _extract_wrapper_cover_images(html_text: str, base_dir: str) -> tuple[str, ...]:
    parser = _CoverWrapperHtmlParser(base_dir)
    parser.feed(html_text)
    parser.close()
    return tuple(parser.image_paths)


def _discover_epub_cover(
    reader: _BudgetedEpubReader,
    obfuscated_paths: set[str],
    opf_dir: str,
    parsed: _ParsedOpf,
) -> bytes | None:
    seen_wrappers: set[str] = set()
    seen_images: set[str] = set()
    wrapper_attempts = 0
    image_attempts = 0

    def try_image(href: str, media_type: str = "") -> bytes | None:
        nonlocal image_attempts
        if href in seen_images or href in obfuscated_paths or href not in reader.members:
            return None
        seen_images.add(href)
        if not media_type and href in parsed.manifest_by_href:
            media_type = parsed.manifest_by_href[href].media_type
        expected_format = _expected_cover_format(href, media_type)
        if expected_format is None or image_attempts >= _MAX_COVER_IMAGE_ATTEMPTS:
            return None
        image_attempts += 1
        try:
            data = reader.read(reader.members[href], _MAX_COVER_BYTES)
        except (ValueError, OSError, zipfile.BadZipFile, EOFError, RuntimeError, zlib.error):
            return None
        return data if _matches_cover_signature(data, expected_format) else None

    def try_wrapper(wrapper_href: str) -> bytes | None:
        nonlocal wrapper_attempts
        if (
            wrapper_href in seen_wrappers
            or wrapper_href in obfuscated_paths
            or wrapper_href not in reader.members
            or wrapper_attempts >= _MAX_COVER_WRAPPER_ATTEMPTS
        ):
            return None
        seen_wrappers.add(wrapper_href)
        wrapper_attempts += 1
        try:
            wrapper_bytes = reader.read(reader.members[wrapper_href], _MAX_META_BYTES)
            if _has_entity_declaration(wrapper_bytes):
                return None
            wrapper_text = _decode_txt_bytes(wrapper_bytes)
            img_hrefs = _extract_wrapper_cover_images(wrapper_text, posixpath.dirname(wrapper_href))
        except (ValueError, UnicodeError, OSError, zipfile.BadZipFile, EOFError, RuntimeError, zlib.error):
            return None
        for img_href in img_hrefs:
            cover = try_image(img_href)
            if cover is not None:
                return cover
        return None

    def try_target(href: str, item: _ManifestItem | None = None) -> bytes | None:
        resolved_item = item or parsed.manifest_by_href.get(href)
        if _is_html_path(href, resolved_item):
            return try_wrapper(href)
        media_type = resolved_item.media_type if resolved_item is not None else ""
        return try_image(href, media_type)

    # 1. EPUB 3 manifest cover-image
    for item in parsed.manifest_items:
        if "cover-image" in item.properties:
            cover = try_image(item.href, item.media_type)
            if cover is not None:
                return cover

    # 2. EPUB 2 <meta name="cover" content="..."/>
    for ref in parsed.meta_cover_refs:
        item = parsed.manifest.get(ref)
        if item is not None:
            cover = try_target(item.href, item)
            if cover is not None:
                return cover
            continue
        resolved = _safe_resolve_optional_path(opf_dir, ref)
        if resolved is not None:
            cover = try_target(resolved)
            if cover is not None:
                return cover

    # 3. OPF <guide> cover reference (image or XHTML wrapper)
    for guide_href in parsed.guide_cover_hrefs:
        cover = try_target(guide_href)
        if cover is not None:
            return cover

    # 4. EPUB 3 nav landmarks cover link (image or XHTML wrapper)
    seen_nav: set[str] = set()
    for nav_item in parsed.manifest_items:
        if "nav" not in nav_item.properties or nav_item.href in seen_nav:
            continue
        seen_nav.add(nav_item.href)
        if nav_item.href in obfuscated_paths or nav_item.href not in reader.members:
            continue
        try:
            nav_bytes = reader.read(reader.members[nav_item.href], _MAX_META_BYTES)
            if _has_entity_declaration(nav_bytes):
                continue
            _, _, landmark_covers = _parse_nav_document(
                nav_bytes, posixpath.dirname(nav_item.href), skip_invalid_refs=True
            )
        except (ValueError, UnicodeError, OSError, zipfile.BadZipFile, EOFError, RuntimeError, zlib.error):
            continue
        for landmark_href in landmark_covers:
            cover = try_target(landmark_href)
            if cover is not None:
                return cover

    return None


def _parse_ncx_xml(data: bytes, base_dir: str) -> dict[str, str]:
    root = _parse_xml_bytes(data, "NCX")
    exact_titles: dict[str, str] = {}
    first_titles: dict[str, str] = {}

    for elem in root.iter():
        if _local_name(elem.tag) != "navPoint":
            continue
        label = ""
        src = ""
        for child in elem:
            child_name = _local_name(child.tag)
            if child_name == "navLabel":
                for text_el in child:
                    if _local_name(text_el.tag) == "text":
                        label = _WHITESPACE_RE.sub(" ", "".join(text_el.itertext())).strip()
                        break
            elif child_name == "content":
                src = child.attrib.get("src", "").strip()
        if not label or not src:
            continue
        resolved = _resolve_archive_path(base_dir, src, allow_external=True)
        if resolved is None:
            continue
        first_titles.setdefault(resolved, label)
        if "#" not in src:
            exact_titles.setdefault(resolved, label)

    merged = dict(first_titles)
    merged.update(exact_titles)
    return merged


def _is_html_item(item: _ManifestItem) -> bool:
    if item.media_type in _HTML_MEDIA_TYPES:
        return True
    if not item.media_type:
        return posixpath.splitext(item.href)[1].lower() in _HTML_EXTENSIONS
    return False


class _HtmlTextExtractor(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self._stack: list[tuple[str, bool, bool]] = []
        self._skip_depth = 0
        self._pre_depth = 0
        self._in_title = False
        self._title_parts: list[str] = []
        self._heading_tag: str | None = None
        self._heading_parts: list[str] = []
        self._current_lines: list[str] = []
        self._current_line_parts: list[str] = []
        self.blocks: list[str] = []
        self.first_heading: str | None = None
        self.head_title: str | None = None
        self.is_non_reading = False

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag_l = tag.lower()
        attr_map = {k.lower(): (v or "") for k, v in attrs}

        if tag_l in ("html", "body"):
            types = set(attr_map.get("epub:type", "").lower().split())
            types.update(attr_map.get("role", "").lower().split())
            if types & _NON_READING_TYPES:
                self.is_non_reading = True

        if tag_l == "br":
            if self._skip_depth == 0:
                self._flush_line(preserve_empty=True)
            return

        if tag_l in _VOID_TAGS:
            if tag_l == "hr" and self._skip_depth == 0:
                self._flush_block()
            return

        if tag_l == "title" and self._stack and self._stack[-1][0] == "head":
            self._in_title = True
            self._title_parts = []

        is_hidden = "hidden" in attr_map or bool(_DISPLAY_NONE_RE.search(attr_map.get("style", "")))
        skipped = tag_l in _SKIP_TAGS or is_hidden
        is_pre = tag_l == "pre"
        self._stack.append((tag_l, skipped, is_pre))
        if skipped:
            self._skip_depth += 1
        if is_pre:
            self._pre_depth += 1

        if self._skip_depth > 0:
            return

        if tag_l in _BLOCK_TAGS:
            self._flush_block()
        if tag_l in _HEADING_TAGS and self._heading_tag is None and self.first_heading is None:
            self._heading_tag = tag_l
            self._heading_parts = []

    def handle_data(self, data: str) -> None:
        if self._in_title:
            self._title_parts.append(data)
        if self._skip_depth > 0:
            return
        if self._heading_tag is not None:
            self._heading_parts.append(data)

        if self._pre_depth > 0:
            normalized = data.replace("\r\n", "\n").replace("\r", "\n")
            pieces = normalized.split("\n")
            for idx, piece in enumerate(pieces):
                self._current_line_parts.append(piece)
                if idx + 1 < len(pieces):
                    self._flush_line(preserve_empty=True, preformatted=True)
            return

        collapsed = _WHITESPACE_RE.sub(" ", data)
        self._current_line_parts.append(collapsed)

    def handle_endtag(self, tag: str) -> None:
        tag_l = tag.lower()
        if tag_l == "title" and self._in_title:
            self._in_title = False
            title = _WHITESPACE_RE.sub(" ", "".join(self._title_parts)).strip()
            if title and self.head_title is None:
                self.head_title = title

        match_idx = -1
        for idx in range(len(self._stack) - 1, -1, -1):
            if self._stack[idx][0] == tag_l:
                match_idx = idx
                break
        if match_idx < 0:
            return

        if self._heading_tag == tag_l and self.first_heading is None:
            heading = _WHITESPACE_RE.sub(" ", "".join(self._heading_parts)).strip()
            if heading:
                self.first_heading = heading
            self._heading_tag = None
            self._heading_parts = []

        was_active = self._skip_depth == 0
        while len(self._stack) > match_idx:
            popped_tag, popped_skipped, popped_pre = self._stack.pop()
            if popped_skipped:
                self._skip_depth -= 1
            if popped_pre:
                self._pre_depth -= 1
            if was_active and popped_tag in _BLOCK_TAGS:
                self._flush_block()

    def close(self) -> None:
        super().close()
        self._flush_block()

    def _flush_line(self, *, preserve_empty: bool = False, preformatted: bool = False) -> None:
        raw_line = "".join(self._current_line_parts)
        self._current_line_parts = []
        if preformatted or self._pre_depth > 0:
            line = raw_line.rstrip()
        else:
            line = _WHITESPACE_RE.sub(" ", raw_line).strip()
        if line or preserve_empty:
            self._current_lines.append(line)

    def _flush_block(self) -> None:
        self._flush_line(preserve_empty=False)
        while self._current_lines and not self._current_lines[0]:
            self._current_lines.pop(0)
        while self._current_lines and not self._current_lines[-1]:
            self._current_lines.pop()
        if self._current_lines:
            self.blocks.append("\n".join(self._current_lines))
            self._current_lines = []


def _extract_html_content(html_text: str) -> tuple[str, str | None, str | None, bool]:
    extractor = _HtmlTextExtractor()
    extractor.feed(html_text)
    extractor.close()
    text = "\n\n".join(extractor.blocks).strip()
    return text, extractor.first_heading, extractor.head_title, extractor.is_non_reading
