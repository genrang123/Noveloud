"""Tests for bounded EPUB metadata and cover discovery for M4B export."""

from __future__ import annotations

from pathlib import Path
import zipfile

import pytest

from story_audiobook.projects import importers
from story_audiobook.projects.importers import (
    DraftChapter,
    EpubM4bMetadata,
    load_epub,
    read_epub_m4b_metadata,
)

_MINIMAL_PNG = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfake-png-payload"
_MINIMAL_JPEG = b"\xff\xd8\xff\xe0\x00\x10JFIFfake-jpeg-payload"

_CONTAINER_XML = (
    b'<?xml version="1.0" encoding="utf-8"?>'
    b'<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
    b"<rootfiles>"
    b'<rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>'
    b"</rootfiles>"
    b"</container>"
)


def _write_epub(path: Path, entries: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for name, data in entries:
            zf.writestr(name, data)


def _opf(
    *,
    metadata: str = "<dc:title>Sample Book</dc:title>",
    manifest: str = "",
    spine: str | None = '<itemref idref="ch1"/>',
    guide: str = "",
    version: str = "3.0",
) -> bytes:
    guide_xml = f"<guide>{guide}</guide>" if guide else ""
    spine_xml = f"<spine>{spine}</spine>" if spine is not None else ""
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        f'<package version="{version}" xmlns="http://www.idpf.org/opf">'
        f'<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">{metadata}</metadata>'
        f"<manifest>{manifest}</manifest>"
        f"{spine_xml}"
        f"{guide_xml}"
        "</package>"
    ).encode("utf-8")


def test_epub3_cover_image_jpeg_and_png(tmp_path: Path) -> None:
    epub_jpg = tmp_path / "epub3_jpg.epub"
    _write_epub(
        epub_jpg,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>  Hải   Đăng \n\t Trong Sương  </dc:title>",
                    manifest=(
                        '<item id="cover" href="Images/cover.jpg" '
                        'media-type="image/jpeg" properties="svg cover-image"/>'
                        '<item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>'
                    ),
                ),
            ),
            ("OEBPS/Images/cover.jpg", _MINIMAL_JPEG),
            ("OEBPS/Text/ch1.xhtml", b"<html><body><p>Hello.</p></body></html>"),
        ],
    )
    meta_jpg = read_epub_m4b_metadata(epub_jpg, include_cover=True)
    assert meta_jpg == EpubM4bMetadata(title="Hải Đăng Trong Sương", cover=_MINIMAL_JPEG)

    epub_png = tmp_path / "epub3_png.epub"
    _write_epub(
        epub_png,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>PNG Book</dc:title>",
                    manifest=(
                        '<item id="cover" href="Images/COVER.PNG" '
                        'media-type="" properties="cover-image"/>'
                    ),
                    spine="",
                ),
            ),
            ("OEBPS/Images/COVER.PNG", _MINIMAL_PNG),
        ],
    )
    meta_png = read_epub_m4b_metadata(epub_png, include_cover=True)
    assert meta_png == EpubM4bMetadata(title="PNG Book", cover=_MINIMAL_PNG)


def test_epub2_meta_cover_by_id_href_and_legacy_metadata(tmp_path: Path) -> None:
    epub_id = tmp_path / "epub2_id.epub"
    _write_epub(
        epub_id,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    version="2.0",
                    metadata=(
                        "<dc-metadata>"
                        "<dc:title>Legacy Wrapper &amp; Title</dc:title>"
                        "</dc-metadata>"
                        "<x-metadata>"
                        '<meta content="cover-img" name="cover"/>'
                        "</x-metadata>"
                    ),
                    manifest=(
                        '<item id="other" href="Images/illu.png" media-type="image/png"/>'
                        '<item id="cover-img" href="Images/cover.png" media-type="image/png"/>'
                    ),
                    spine="",
                ),
            ),
            ("OEBPS/Images/illu.png", b"\x89PNG\r\n\x1a\nother-image"),
            ("OEBPS/Images/cover.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(epub_id, include_cover=True) == EpubM4bMetadata(
        title="Legacy Wrapper & Title", cover=_MINIMAL_PNG
    )

    # Some EPUB 2 producers put the image href directly in <meta name="cover" content="..."/>.
    epub_href = tmp_path / "epub2_href.epub"
    _write_epub(
        epub_href,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    version="2.0",
                    metadata='<dc:title>Href Meta</dc:title><meta name="cover" content="Images/cover.jpg"/>',
                    manifest='<item id="c" href="Images/cover.jpg" media-type="image/jpeg"/>',
                    spine="",
                ),
            ),
            ("OEBPS/Images/cover.jpg", _MINIMAL_JPEG),
        ],
    )
    assert read_epub_m4b_metadata(epub_href, include_cover=True) == EpubM4bMetadata(
        title="Href Meta", cover=_MINIMAL_JPEG
    )


def test_guide_cover_direct_and_xhtml_wrappers(tmp_path: Path) -> None:
    # Guide pointing directly to an image
    epub_direct = tmp_path / "guide_direct.epub"
    _write_epub(
        epub_direct,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    version="2.0",
                    metadata="<dc:title>Guide Direct</dc:title>",
                    manifest='<item id="c" href="Images/cover.jpg" media-type="image/jpeg"/>',
                    guide='<reference type="cover" title="Cover" href="Images/cover.jpg"/>',
                    spine="",
                ),
            ),
            ("OEBPS/Images/cover.jpg", _MINIMAL_JPEG),
        ],
    )
    assert read_epub_m4b_metadata(epub_direct, include_cover=True) == EpubM4bMetadata(
        title="Guide Direct", cover=_MINIMAL_JPEG
    )

    # Guide pointing to an XHTML wrapper using <img>, ignoring hidden/external/traversal images
    epub_img_wrapper = tmp_path / "guide_img_wrapper.epub"
    _write_epub(
        epub_img_wrapper,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    version="2.0",
                    metadata="<dc:title>Img Wrapper</dc:title>",
                    manifest=(
                        '<item id="cov" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>'
                        '<item id="art" href="Images/My Cover.png" media-type="image/png"/>'
                    ),
                    guide='<reference type="cover" href="Text/cover.xhtml#top"/>',
                    spine="",
                ),
            ),
            (
                "OEBPS/Text/cover.xhtml",
                b'<?xml version="1.0" encoding="utf-8"?>'
                b'<html xmlns="http://www.w3.org/1999/xhtml">'
                b"<head><title>Cover</title></head>"
                b"<body>"
                b'<div hidden="hidden"><img src="../Images/hidden.png"/></div>'
                b'<div style="display:none"><img src="../Images/none.png"/></div>'
                b'<img src="https://example.com/tracker.png"/>'
                b'<img src="../../outside.png"/>'
                b'<img src="../Images/My%20Cover.png?v=1"/>'
                b"</body></html>",
            ),
            ("OEBPS/Images/My Cover.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(epub_img_wrapper, include_cover=True) == EpubM4bMetadata(
        title="Img Wrapper", cover=_MINIMAL_PNG
    )

    # Guide pointing to a Calibre-style SVG <image xlink:href="..."> XHTML wrapper
    epub_svg_wrapper = tmp_path / "guide_svg_wrapper.epub"
    _write_epub(
        epub_svg_wrapper,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    version="2.0",
                    metadata="<dc:title>SVG Wrapper</dc:title>",
                    manifest=(
                        '<item id="titlepage" href="titlepage.xhtml" media-type="application/xhtml+xml"/>'
                        '<item id="cov" href="cover.jpeg" media-type="image/jpeg"/>'
                    ),
                    guide='<reference type="cover" title="Cover" href="titlepage.xhtml"/>',
                    spine="",
                ),
            ),
            (
                "OEBPS/titlepage.xhtml",
                b'<?xml version="1.0" encoding="utf-8"?>'
                b'<html xmlns="http://www.w3.org/1999/xhtml">'
                b"<body>"
                b'<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">'
                b'<image width="600" height="800" xlink:href="cover.jpeg"/>'
                b"</svg></body></html>",
            ),
            ("OEBPS/cover.jpeg", _MINIMAL_JPEG),
        ],
    )
    assert read_epub_m4b_metadata(epub_svg_wrapper, include_cover=True) == EpubM4bMetadata(
        title="SVG Wrapper", cover=_MINIMAL_JPEG
    )


def test_landmarks_cover_and_precedence_fallback(tmp_path: Path) -> None:
    # Landmarks fallback when OPF has neither cover-image, meta cover, nor guide cover
    epub_landmarks = tmp_path / "landmarks.epub"
    _write_epub(
        epub_landmarks,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Landmarks Book</dc:title>",
                    manifest=(
                        '<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>'
                        '<item id="covpage" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>'
                        '<item id="covimg" href="Images/cover.png" media-type="image/png"/>'
                    ),
                    spine="",
                ),
            ),
            (
                "OEBPS/nav.xhtml",
                b'<?xml version="1.0" encoding="utf-8"?>'
                b'<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">'
                b"<body>"
                b'<nav epub:type="landmarks"><ol>'
                b'<li><a epub:type="cover" href="Text/cover.xhtml">Cover</a></li>'
                b"</ol></nav></body></html>",
            ),
            (
                "OEBPS/Text/cover.xhtml",
                b'<html><body><svg><image href="../Images/cover.png"/></svg></body></html>',
            ),
            ("OEBPS/Images/cover.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(epub_landmarks, include_cover=True) == EpubM4bMetadata(
        title="Landmarks Book", cover=_MINIMAL_PNG
    )

    # Priority: EPUB3 cover-image > EPUB2 meta cover > guide cover; skip unsupported SVG cover-image
    epub_prio = tmp_path / "priority.epub"
    _write_epub(
        epub_prio,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata='<dc:title>Priority</dc:title><meta name="cover" content="meta-cov"/>',
                    manifest=(
                        '<item id="svg-cov" href="cover.svg" media-type="image/svg+xml" properties="cover-image"/>'
                        '<item id="meta-cov" href="meta.jpg" media-type="image/jpeg"/>'
                        '<item id="guide-cov" href="guide.png" media-type="image/png"/>'
                    ),
                    guide='<reference type="cover" href="guide.png"/>',
                    spine="",
                ),
            ),
            ("OEBPS/cover.svg", b"<svg/>"),
            ("OEBPS/meta.jpg", _MINIMAL_JPEG),
            ("OEBPS/guide.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(epub_prio, include_cover=True) == EpubM4bMetadata(
        title="Priority", cover=_MINIMAL_JPEG
    )


def test_dc_title_prefers_main_title_and_handles_refinements(tmp_path: Path) -> None:
    epub_path = tmp_path / "titles.epub"
    _write_epub(
        epub_path,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata=(
                        '<meta refines="#t_main" property="title-type">MAIN</meta>'
                        '<meta refines="#t_sub" property="title-type">subtitle</meta>'
                        '<meta refines="#t_col" property="title-type">collection</meta>'
                        '<meta refines="#t_ext" property="title-type">extended</meta>'
                        '<meta refines="#t_empty" property="title-type">main</meta>'
                        '<meta refines="#t_main" property="display-seq">1</meta>'
                        '<dc:title id="t_empty">   </dc:title>'
                        '<dc:title id="t_col">Series Anthology</dc:title>'
                        '<dc:title id="t_sub">A Tale of Two Cities</dc:title>'
                        '<dc:title id="t_ext">侠客行（上）：A Tale of Two Cities</dc:title>'
                        '<dc:title id="t_main">  侠客行\t\n（上）\u2028 </dc:title>'
                    ),
                    spine="",
                ),
            ),
        ],
    )
    assert read_epub_m4b_metadata(epub_path, include_cover=False) == EpubM4bMetadata(
        title="侠客行 （上）", cover=None
    )

    # Unrefined dc:title preferred over collection/subtitle when no explicit main title exists
    epub_unrefined = tmp_path / "unrefined.epub"
    _write_epub(
        epub_unrefined,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata=(
                        '<dc:title id="c1">Series Name</dc:title>'
                        '<meta refines="#c1" property="title-type">collection</meta>'
                        "<dc:title>Actual Book Title</dc:title>"
                    ),
                    spine="",
                ),
            ),
        ],
    )
    assert read_epub_m4b_metadata(epub_unrefined, include_cover=False).title == "Actual Book Title"

    # Superscript / non-ASCII digits and overlong display-seq values are ignored without failing import or metadata read
    huge_seq = "9" * 5000
    epub_bad_seq = tmp_path / "bad_display_seq.epub"
    _write_epub(
        epub_bad_seq,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata=(
                        '<dc:title id="t_super">Superscript Seq Title</dc:title>'
                        '<meta refines="#t_super" property="title-type">main</meta>'
                        '<meta refines="#t_super" property="display-seq">²</meta>'
                        '<dc:title id="t_huge">Huge Seq Title</dc:title>'
                        '<meta refines="#t_huge" property="title-type">main</meta>'
                        f'<meta refines="#t_huge" property="display-seq">{huge_seq}</meta>'
                        '<dc:title id="t_valid">Ordered Main Title</dc:title>'
                        '<meta refines="#t_valid" property="title-type">main</meta>'
                        '<meta refines="#t_valid" property="display-seq">002</meta>'
                    ),
                    manifest='<item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>',
                    spine='<itemref idref="ch1"/>',
                ),
            ),
            ("OEBPS/Text/ch1.xhtml", b"<html><body><h1>Ch 1</h1><p>Body text.</p></body></html>"),
        ],
    )
    assert read_epub_m4b_metadata(epub_bad_seq, include_cover=False) == EpubM4bMetadata(
        title="Ordered Main Title", cover=None
    )
    chapters, _ = load_epub(epub_bad_seq)
    assert chapters == [DraftChapter(title="Ch 1", text="Ch 1\n\nBody text.", included=True)]

    # When all display-seq values are malformed/overlong, keep first main title harmlessly
    epub_only_bad_seq = tmp_path / "only_bad_display_seq.epub"
    _write_epub(
        epub_only_bad_seq,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata=(
                        '<dc:title id="t1">Kept Title</dc:title>'
                        '<meta refines="#t1" property="title-type">main</meta>'
                        '<meta refines="#t1" property="display-seq">²</meta>'
                        '<dc:title id="t2">Second Title</dc:title>'
                        '<meta refines="#t2" property="title-type">main</meta>'
                        f'<meta refines="#t2" property="display-seq">{huge_seq}</meta>'
                    ),
                    manifest='<item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>',
                    spine='<itemref idref="ch1"/>',
                ),
            ),
            ("OEBPS/Text/ch1.xhtml", b"<html><body><p>Hello world.</p></body></html>"),
        ],
    )
    assert read_epub_m4b_metadata(epub_only_bad_seq, include_cover=False) == EpubM4bMetadata(
        title="Kept Title", cover=None
    )
    assert load_epub(epub_only_bad_seq)[0] == [
        DraftChapter(title="Section 1", text="Hello world.", included=True)
    ]


def test_include_cover_false_avoids_image_and_wrapper_reads(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    epub_path = tmp_path / "no_cover_read.epub"
    _write_epub(
        epub_path,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata='<dc:title>Title Only</dc:title><meta name="cover" content="c_img"/>',
                    manifest=(
                        '<item id="c_img" href="Images/cover.png" media-type="image/png" properties="cover-image"/>'
                        '<item id="c_wrap" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>'
                        '<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>'
                    ),
                    guide='<reference type="cover" href="Text/cover.xhtml"/>',
                    spine="",
                ),
            ),
            ("OEBPS/Images/cover.png", _MINIMAL_PNG),
            ("OEBPS/Text/cover.xhtml", b'<html><body><img src="../Images/cover.png"/></body></html>'),
            ("OEBPS/nav.xhtml", b"<html><body/></html>"),
        ],
    )

    opened_members: list[str] = []
    orig_open = zipfile.ZipFile.open

    def tracked_open(self: zipfile.ZipFile, name: str | zipfile.ZipInfo, *args: object, **kwargs: object) -> object:
        member_name = name.filename if isinstance(name, zipfile.ZipInfo) else name
        opened_members.append(member_name)
        return orig_open(self, name, *args, **kwargs)  # type: ignore[arg-type]

    monkeypatch.setattr(zipfile.ZipFile, "open", tracked_open)

    meta = read_epub_m4b_metadata(epub_path, include_cover=False)
    assert meta == EpubM4bMetadata(title="Title Only", cover=None)
    assert opened_members == ["META-INF/container.xml", "OEBPS/content.opf"]


def test_no_arbitrary_illustration_picked(tmp_path: Path) -> None:
    epub_path = tmp_path / "illustrations_only.epub"
    _write_epub(
        epub_path,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Illustrated Novel</dc:title>",
                    manifest=(
                        '<item id="cover" href="Images/cover.png" media-type="image/png"/>'
                        '<item id="art1" href="Images/map.jpg" media-type="image/jpeg"/>'
                        '<item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>'
                    ),
                    guide='<reference type="text" href="Text/ch1.xhtml"/>',
                    spine='<itemref idref="ch1"/>',
                ),
            ),
            ("OEBPS/Images/cover.png", _MINIMAL_PNG),
            ("OEBPS/Images/map.jpg", _MINIMAL_JPEG),
            (
                "OEBPS/Text/ch1.xhtml",
                b'<html><body><img src="../Images/map.jpg"/><p>Chapter 1</p></body></html>',
            ),
        ],
    )
    assert read_epub_m4b_metadata(epub_path, include_cover=True) == EpubM4bMetadata(
        title="Illustrated Novel", cover=None
    )


def test_unsupported_or_corrupt_cover_is_harmless_and_preserves_title(tmp_path: Path) -> None:
    cases = [
        ("cover.webp", "image/webp", b"RIFF\x00\x00\x00\x00WEBPfake"),
        ("cover.gif", "image/gif", b"GIF89a\x01\x00\x01\x00"),
        ("cover.svg", "image/svg+xml", b"<svg/>"),
        ("empty.png", "image/png", b"\x89PNG\r\n\x1a\n"),
        ("empty.jpg", "image/jpeg", b"\xff\xd8\xff"),
        ("mismatch.jpg", "image/jpeg", _MINIMAL_PNG),
        ("mismatch.png", "image/png", _MINIMAL_JPEG),
        ("garbage.png", "image/png", b"not-a-png"),
    ]
    for idx, (fname, media_type, payload) in enumerate(cases):
        epub_path = tmp_path / f"bad_cover_{idx}.epub"
        _write_epub(
            epub_path,
            [
                ("META-INF/container.xml", _CONTAINER_XML),
                (
                    "OEBPS/content.opf",
                    _opf(
                        metadata="<dc:title>Still Readable</dc:title>",
                        manifest=(
                            f'<item id="c" href="Images/{fname}" media-type="{media_type}" '
                            'properties="cover-image"/>'
                        ),
                        spine="",
                    ),
                ),
                (f"OEBPS/Images/{fname}", payload),
            ],
        )
        assert read_epub_m4b_metadata(epub_path, include_cover=True) == EpubM4bMetadata(
            title="Still Readable", cover=None
        )

    # Bad CRC on cover member still preserves title
    crc_epub = tmp_path / "bad_crc_cover.epub"
    with zipfile.ZipFile(crc_epub, "w", compression=zipfile.ZIP_STORED) as zf:
        zf.writestr("META-INF/container.xml", _CONTAINER_XML)
        zf.writestr(
            "OEBPS/content.opf",
            _opf(
                metadata="<dc:title>Bad CRC Cover</dc:title>",
                manifest='<item id="c" href="cover.png" media-type="image/png" properties="cover-image"/>',
                spine="",
            ),
        )
        zf.writestr("OEBPS/cover.png", _MINIMAL_PNG)
    raw = bytearray(crc_epub.read_bytes())
    # Corrupt stored payload bytes to trigger BadZipFile CRC error on cover read
    idx = raw.find(b"fake-png-payload")
    assert idx > 0
    raw[idx] ^= 0xFF
    crc_epub.write_bytes(bytes(raw))
    assert read_epub_m4b_metadata(crc_epub, include_cover=True) == EpubM4bMetadata(
        title="Bad CRC Cover", cover=None
    )


def test_missing_and_corrupt_epubs_are_harmless(tmp_path: Path) -> None:
    assert read_epub_m4b_metadata(tmp_path / "missing.epub", include_cover=True) == EpubM4bMetadata()
    assert read_epub_m4b_metadata(tmp_path, include_cover=True) == EpubM4bMetadata()

    garbage = tmp_path / "garbage.epub"
    garbage.write_bytes(b"not a zip archive at all")
    assert read_epub_m4b_metadata(garbage, include_cover=True) == EpubM4bMetadata()

    no_container = tmp_path / "no_container.epub"
    _write_epub(no_container, [("content.opf", _opf())])
    assert read_epub_m4b_metadata(no_container, include_cover=True) == EpubM4bMetadata()

    bad_opf = tmp_path / "bad_opf.epub"
    _write_epub(
        bad_opf,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            ("OEBPS/content.opf", b"<package><metadata><dc:title>unclosed"),
        ],
    )
    assert read_epub_m4b_metadata(bad_opf, include_cover=True) == EpubM4bMetadata()

    # Missing <spine> completely still extracts title and cover
    no_spine = tmp_path / "no_spine.epub"
    _write_epub(
        no_spine,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>No Spine Book</dc:title>",
                    manifest='<item id="c" href="cover.jpg" media-type="image/jpeg" properties="cover-image"/>',
                    spine=None,
                ),
            ),
            ("OEBPS/cover.jpg", _MINIMAL_JPEG),
        ],
    )
    assert read_epub_m4b_metadata(no_spine, include_cover=True) == EpubM4bMetadata(
        title="No Spine Book", cover=_MINIMAL_JPEG
    )

    # Missing dc:title still returns cover if valid
    no_title = tmp_path / "no_title.epub"
    _write_epub(
        no_title,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="",
                    manifest='<item id="c" href="cover.jpg" media-type="image/jpeg" properties="cover-image"/>',
                    spine="",
                ),
            ),
            ("OEBPS/cover.jpg", _MINIMAL_JPEG),
        ],
    )
    assert read_epub_m4b_metadata(no_title, include_cover=True) == EpubM4bMetadata(
        title=None, cover=_MINIMAL_JPEG
    )


def test_archive_safety_drm_entity_traversal_and_bounds(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # Allowed font obfuscation does not block title or unencrypted cover; obfuscated cover is skipped.
    font_obf = tmp_path / "font_obf.epub"
    _write_epub(
        font_obf,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "META-INF/encryption.xml",
                b'<?xml version="1.0" encoding="utf-8"?>'
                b'<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
                b'<EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#">'
                b'<EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/>'
                b'<CipherData><CipherReference URI="OEBPS/Fonts/a.woff2"/></CipherData>'
                b"</EncryptedData></encryption>",
            ),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Obfuscated Font Book</dc:title>",
                    manifest='<item id="c" href="cover.png" media-type="image/png" properties="cover-image"/>',
                    spine="",
                ),
            ),
            ("OEBPS/Fonts/a.woff2", b"font-bytes"),
            ("OEBPS/cover.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(font_obf, include_cover=True) == EpubM4bMetadata(
        title="Obfuscated Font Book", cover=_MINIMAL_PNG
    )

    # Obfuscated cover image is skipped (never returned as raw image bytes) while title remains
    obf_cover = tmp_path / "obf_cover.epub"
    _write_epub(
        obf_cover,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "META-INF/encryption.xml",
                b'<?xml version="1.0" encoding="utf-8"?>'
                b'<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
                b'<EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#">'
                b'<EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/>'
                b'<CipherData><CipherReference URI="OEBPS/cover.png"/></CipherData>'
                b"</EncryptedData></encryption>",
            ),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Obfuscated Cover Book</dc:title>",
                    manifest='<item id="c" href="cover.png" media-type="image/png" properties="cover-image"/>',
                    spine="",
                ),
            ),
            ("OEBPS/cover.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(obf_cover, include_cover=True) == EpubM4bMetadata(
        title="Obfuscated Cover Book", cover=None
    )

    # XML entity declaration inside cover XHTML wrapper skips wrapper harmlessly while keeping title
    xxe_wrapper = tmp_path / "xxe_wrapper.epub"
    _write_epub(
        xxe_wrapper,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Safe Wrapper Title</dc:title>",
                    manifest=(
                        '<item id="cov" href="cover.xhtml" media-type="application/xhtml+xml"/>'
                        '<item id="art" href="cover.png" media-type="image/png"/>'
                    ),
                    guide='<reference type="cover" href="cover.xhtml"/>',
                    spine="",
                ),
            ),
            (
                "OEBPS/cover.xhtml",
                b'<?xml version="1.0"?><!DOCTYPE html [<!ENTITY x "y">]>'
                b'<html><body><img src="cover.png"/></body></html>',
            ),
            ("OEBPS/cover.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(xxe_wrapper, include_cover=True) == EpubM4bMetadata(
        title="Safe Wrapper Title", cover=None
    )

    # DRM marker -> harmless empty metadata
    drm_epub = tmp_path / "drm.epub"
    _write_epub(
        drm_epub,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            ("META-INF/rights.xml", b"<rights/>"),
            ("OEBPS/content.opf", _opf(metadata="<dc:title>Locked</dc:title>", spine="")),
        ],
    )
    assert read_epub_m4b_metadata(drm_epub, include_cover=True) == EpubM4bMetadata()

    # Unsafe ZIP member path -> harmless empty metadata
    bad_zip_member = tmp_path / "bad_member.epub"
    _write_epub(
        bad_zip_member,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            ("OEBPS/content.opf", _opf(metadata="<dc:title>Bad</dc:title>", spine="")),
            ("../escape.png", _MINIMAL_PNG),
        ],
    )
    assert read_epub_m4b_metadata(bad_zip_member, include_cover=True) == EpubM4bMetadata()

    # XML entity declaration in OPF -> harmless empty metadata
    xxe_opf = tmp_path / "xxe.epub"
    _write_epub(
        xxe_opf,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                b'<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "b">]>'
                b'<package xmlns="http://www.idpf.org/opf"><metadata/></package>',
            ),
        ],
    )
    assert read_epub_m4b_metadata(xxe_opf, include_cover=True) == EpubM4bMetadata()

    # Path traversal in cover href skips cover safely while keeping valid title
    traversal_cover = tmp_path / "traversal_cover.epub"
    _write_epub(
        traversal_cover,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Safe Title</dc:title>",
                    manifest=(
                        '<item id="c" href="../../secret.png" '
                        'media-type="image/png" properties="cover-image"/>'
                    ),
                    spine="",
                ),
            ),
        ],
    )
    assert read_epub_m4b_metadata(traversal_cover, include_cover=True) == EpubM4bMetadata(
        title="Safe Title", cover=None
    )

    # Bounded cover size: oversized cover (including forged ZipInfo.file_size decompression bomb) is skipped
    bomb_epub = tmp_path / "bomb_cover.epub"
    _write_epub(
        bomb_epub,
        [
            ("META-INF/container.xml", _CONTAINER_XML),
            (
                "OEBPS/content.opf",
                _opf(
                    metadata="<dc:title>Bounded Book</dc:title>",
                    manifest='<item id="c" href="cover.png" media-type="image/png" properties="cover-image"/>',
                    spine="",
                ),
            ),
            ("OEBPS/cover.png", _MINIMAL_PNG + b"0" * 512),
        ],
    )
    monkeypatch.setattr(importers, "_MAX_COVER_BYTES", 128)
    assert read_epub_m4b_metadata(bomb_epub, include_cover=True) == EpubM4bMetadata(
        title="Bounded Book", cover=None
    )

    # Forged ZipInfo.file_size (pretending to be tiny) is still caught during bounded stream read
    orig_infolist = zipfile.ZipFile.infolist

    def forged_infolist(self: zipfile.ZipFile) -> list[zipfile.ZipInfo]:
        infos = orig_infolist(self)
        for info in infos:
            if info.filename == "OEBPS/cover.png":
                info.file_size = 16
        return infos

    monkeypatch.setattr(zipfile.ZipFile, "infolist", forged_infolist)
    assert read_epub_m4b_metadata(bomb_epub, include_cover=True) == EpubM4bMetadata(
        title="Bounded Book", cover=None
    )

    # Cumulative metadata budget cap prevents unbounded decompression
    monkeypatch.setattr(importers, "_MAX_METADATA_EPUB_BYTES", 100)
    assert read_epub_m4b_metadata(bomb_epub, include_cover=True) == EpubM4bMetadata()
