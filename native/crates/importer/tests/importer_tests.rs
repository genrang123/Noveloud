use crc32fast::Hasher;
use flate2::Compression;
use flate2::write::{DeflateEncoder, ZlibEncoder};
use reader_importer::{
    CoverFormat, DraftChapter, ImportControl, ImportOptions, MAX_TOTAL_EPUB_BYTES, append_volume,
    import_book, import_book_controlled, import_book_with_options, normalize_edition_language,
    normalize_source_language, parse_book, parse_epub, parse_pdf, parse_txt, read_epub_metadata,
    split_txt,
};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
#[path = "../../../test-support/reference.rs"]
mod reference;

#[test]
fn office_fictionbook_and_html_import_preserve_source_and_ignore_non_prose() {
    let dir = tempfile::tempdir().unwrap();
    let docx=build_zip(&[("word/document.xml",r#"<w:document xmlns:w="urn:word"><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Đêm</w:t></w:r></w:p><w:p><w:r><w:t>Đèn </w:t></w:r><w:del><w:t>hidden</w:t></w:del><w:r><w:t>biển</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Ngày</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),true)]);
    let odt=build_zip(&[("content.xml",r#"<document-content><body><text><h>Đêm</h><p>Đèn<s/><span>biển</span><annotation>hidden</annotation></p><h>Ngày</h></text></body></document-content>"#.as_bytes(),false)]);
    let fb2="<FictionBook><description><book-title>Bờ biển</book-title></description><body><section><title><p>Đêm</p></title><p>Đèn <emphasis>biển</emphasis></p></section><section><title><p>Ngày</p></title></section></body><body name='notes'><p>hidden</p></body></FictionBook>".as_bytes().to_vec();
    let html="<html><head><title>Bờ biển</title></head><body><h1>Chapter 1</h1><p>Đèn biển</p><script>hidden</script><h1>Chapter 2</h1><p>Ngày</p></body></html>".as_bytes().to_vec();
    for (ext, bytes) in [("docx", docx), ("odt", odt), ("html", html), ("fb2", fb2)] {
        let path = dir.path().join(format!("Sách.{ext}"));
        fs::write(&path, &bytes).unwrap();
        let book = parse_book(&path).unwrap();
        assert_eq!(book.chapters.len(), 2, "{ext}");
        assert!(book.chapters[0].text.contains("Đèn biển"));
        assert!(!book.chapters.iter().any(|c| c.text.contains("hidden")));
        let project = import_book(&path, &dir.path().join("Books"), "vi", "vi").unwrap();
        assert_eq!(
            fs::read(project.join(format!("source/original.{ext}"))).unwrap(),
            bytes
        );
    }
    for raw in [
        "<FictionBook/>",
        "<!DOCTYPE x [<!ENTITY e SYSTEM 'file:///secret'>]><FictionBook><body><p>&e;</p></body></FictionBook>",
        "<FictionBook><body>",
    ] {
        let file = dir.path().join("bad.fb2");
        fs::write(&file, raw).unwrap();
        assert!(parse_book(&file).is_err());
    }
}

#[test]
fn zip_chapters_are_ordered_bounded_and_never_extracted() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("Bờ biển.zip");
    let data = build_zip(&[
        ("book/Part 10.txt", b"Ten", true),
        ("book/Part 2.html", b"<p>Two</p>", true),
        ("book/Part 1.txt", b"One", false),
    ]);
    fs::write(&file, &data).unwrap();
    let project = import_book(&file, &tmp.path().join("Books"), "en", "vi").unwrap();
    let db = Connection::open(project.join("project.db")).unwrap();
    let mut query = db
        .prepare("SELECT title,text FROM chapters ORDER BY id")
        .unwrap();
    let rows = query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("Part 1".into(), "One".into()),
            ("Part 2".into(), "Two".into()),
            ("Part 10".into(), "Ten".into())
        ]
    );
    assert_eq!(fs::read(project.join("source/original.zip")).unwrap(), data);
    assert!(!tmp.path().join("book").exists());
    for name in [
        "../oops.txt",
        "C:/other.txt",
        "part.txt",
        "nested.zip",
        "image.jpg",
        "other.exe",
    ] {
        fs::write(
            &file,
            build_zip(&[("part.txt", b"One", false), (name, b"Other", true)]),
        )
        .unwrap();
        assert!(parse_book(&file).is_err(), "{name}");
    }
    let mut corrupt = data;
    corrupt[30 + "book/Part 10.txt".len() + 1] ^= 0x7f;
    fs::write(&file, corrupt).unwrap();
    assert!(parse_book(&file).is_err());
}

fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for &(name, data, deflate) in entries {
        let local_offset = out.len() as u32;
        let mut hasher = Hasher::new();
        hasher.update(data);
        let crc = hasher.finalize();

        let (method, compressed): (u16, Vec<u8>) = if deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            (8, enc.finish().unwrap())
        } else {
            (0, data.to_vec())
        };

        let name_bytes = name.as_bytes();
        let flags: u16 = 1 << 11; // UTF-8

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_tounicode_pdf(pages: &[&[&str]], compress_streams: bool) -> Vec<u8> {
    let mut chars: Vec<char> = pages
        .iter()
        .flat_map(|p| p.iter().flat_map(|l| l.chars()))
        .collect();
    chars.push(' ');
    chars.sort_unstable();
    chars.dedup();

    let mut cids: BTreeMap<char, u16> = BTreeMap::new();
    for (idx, &ch) in chars.iter().enumerate() {
        cids.insert(ch, (idx + 1) as u16);
    }

    let mut bfchars = String::new();
    for (&ch, &cid) in &cids {
        let mut utf16 = [0u16; 2];
        let encoded = ch.encode_utf16(&mut utf16);
        let hex: String = encoded.iter().map(|u| format!("{u:04X}")).collect();
        bfchars.push_str(&format!("<{cid:04X}> <{hex}>\n"));
    }

    let cmap = format!(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
         {} beginbfchar\n{bfchars}endbfchar\nendcmap\n\
         CMapName currentdict /CMap defineresource pop\nend\nend\n",
        cids.len()
    );

    let wrap_stream = |raw: &[u8]| -> Vec<u8> {
        let (header, payload) = if compress_streams {
            let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
            z.write_all(raw).unwrap();
            let comp = z.finish().unwrap();
            (
                format!(
                    "<< /Length {} /Filter /FlateDecode >>\nstream\n",
                    comp.len()
                ),
                comp,
            )
        } else {
            (
                format!("<< /Length {} >>\nstream\n", raw.len()),
                raw.to_vec(),
            )
        };
        let mut out = header.into_bytes();
        out.extend_from_slice(&payload);
        out.extend_from_slice(b"\nendstream");
        out
    };

    let mut objects: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.insert(
        3,
        b"<< /Type /Font /Subtype /Type0 /BaseFont /FixtureFont /Encoding /Identity-H \
          /DescendantFonts [4 0 R] /ToUnicode 5 0 R >>"
            .to_vec(),
    );
    objects.insert(
        4,
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /FixtureFont \
          /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
          /DW 1000 /FontDescriptor 6 0 R >>"
            .to_vec(),
    );
    objects.insert(5, wrap_stream(cmap.as_bytes()));
    objects.insert(
        6,
        b"<< /Type /FontDescriptor /FontName /FixtureFont /Flags 32 \
          /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 \
          /CapHeight 700 /StemV 80 >>"
            .to_vec(),
    );

    let mut kids = Vec::new();
    for (idx, lines) in pages.iter().enumerate() {
        let page_num = 7 + idx * 2;
        let content_num = page_num + 1;
        kids.push(format!("{page_num} 0 R"));
        objects.insert(
            page_num,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Resources << /Font << /F1 3 0 R >> >> /Contents {content_num} 0 R >>"
            )
            .into_bytes(),
        );
        let mut content = String::new();
        if !lines.is_empty() {
            content.push_str("BT\n/F1 12 Tf\n72 740 Td\n");
            for (l_idx, line) in lines.iter().enumerate() {
                if l_idx > 0 {
                    content.push_str("0 -20 Td\n");
                }
                let hex: String = line
                    .chars()
                    .map(|ch| format!("{:04X}", cids[&ch]))
                    .collect();
                content.push_str(&format!("<{hex}> Tj\n"));
            }
            content.push_str("ET\n");
        }
        objects.insert(content_num, wrap_stream(content.as_bytes()));
    }

    objects.insert(
        2,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes(),
    );

    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets: BTreeMap<usize, usize> = BTreeMap::new();
    for (num, body) in &objects {
        offsets.insert(*num, out.len());
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let size = objects.keys().max().copied().unwrap() + 1;
    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for num in 1..size {
        let off = offsets[&num];
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n")
            .as_bytes(),
    );
    out
}

fn minimal_png() -> Vec<u8> {
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde".to_vec()
}

fn minimal_jpeg() -> Vec<u8> {
    b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9".to_vec()
}

fn sample_epub_bytes(with_cover_wrapper: bool) -> Vec<u8> {
    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

    let encryption = br#"<?xml version="1.0" encoding="utf-8"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#">
    <EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/>
    <CipherData><CipherReference URI="OEBPS/Fonts/book.woff2"/></CipherData>
  </EncryptedData>
</encryption>"#;

    let opf: &[u8] = if with_cover_wrapper {
        r####"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <metadata>
    <dc:title id="t-sub">A Subtitle</dc:title>
    <meta refines="#t-sub" property="title-type">subtitle</meta>
    <dc:title id="t-main">Ngọn Hải Đăng &#x1F30A;</dc:title>
    <meta refines="#t-main" property="title-type">main</meta>
    <dc:language>vi_VN</dc:language>
    <meta name="cover" content="cover-page"/>
  </metadata>
  <manifest>
    <item id="nav" href="Text/nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="cover-page" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="cover-img" href="Images/cover.jpg" media-type="image/jpeg"/>
    <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="preface" href="Text/preface.xhtml" media-type="application/xhtml+xml"/>
    <item id="copy" href="Text/copyright.xhtml" media-type="application/xhtml+xml"/>
    <item id="font" href="Fonts/book.woff2" media-type="font/woff2"/>
  </manifest>
  <spine>
    <itemref idref="cover-page"/>
    <itemref idref="nav"/>
    <itemref idref="preface" linear="no"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
    <itemref idref="copy"/>
  </spine>
  <guide>
    <reference type="cover" href="Text/cover.xhtml"/>
    <reference type="copyright-page" href="Text/copyright.xhtml"/>
  </guide>
</package>"####
            .as_bytes()
    } else {
        r####"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <metadata>
    <dc:title>Ngọn Hải Đăng</dc:title>
    <dc:language>vi</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="Text/nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="cover-img" href="Images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"####
            .as_bytes()
    };

    let nav = r####"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <nav epub:type="toc">
    <ol>
      <li><a href="ch1.xhtml">Chương 1: Khởi hành</a></li>
      <li><a href="ch2.xhtml#part2">Chương 2: Hải đăng &amp; Sóng</a></li>
    </ol>
  </nav>
</body>
</html>"####
        .as_bytes();

    let cover_xhtml = br#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <div hidden="hidden"><img src="../Images/hidden.jpg"/></div>
  <div><img src="../Images/cover.jpg" alt="Cover"/></div>
</body>
</html>"#;

    let preface = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Lời tựa</title></head><body><p>Preface note.</p></body></html>"#.as_bytes();
    let ch1 = "<?xml version=\"1.0\" encoding=\"utf-8\"?>
<html xmlns=\"http://www.w3.org/1999/xhtml\">
<head><title>Ignored Head</title><style>p{color:red}</style></head>
<body>
  <h1>Heading 1</h1>
  <p>Dòng đầu tiên &mdash; tiếng Việt chuẩn Unicode &#x1F30A;.</p>
  <p style=\"display: none\">Hidden text</p>
  <p>Thử nghiệm<br/>xuống dòng.</p>
</body>
</html>";
    let ch2 = "<?xml version=\"1.0\" encoding=\"utf-8\"?>
<html xmlns=\"http://www.w3.org/1999/xhtml\">
<body>
  <p>第三章 初见。<ruby>海<rt>うみ</rt></ruby>が見える。</p>
  <pre>  Pre line 1\n  Pre line 2</pre>
</body>
</html>";
    let copy_xhtml = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>All rights reserved.</p></body></html>"#;

    let jpg = minimal_jpeg();
    let png = minimal_png();

    let mut entries: Vec<(&str, &[u8], bool)> = vec![
        ("mimetype", b"application/epub+zip", false),
        ("META-INF/container.xml", container, true),
        ("META-INF/encryption.xml", encryption, true),
        ("OEBPS/content.opf", opf, true),
        ("OEBPS/Text/nav.xhtml", nav, true),
        ("OEBPS/Text/ch1.xhtml", ch1.as_bytes(), true),
        ("OEBPS/Text/ch2.xhtml", ch2.as_bytes(), true),
        ("OEBPS/Fonts/book.woff2", b"obfuscated-font-bytes", true),
    ];
    if with_cover_wrapper {
        entries.push(("OEBPS/Text/cover.xhtml", cover_xhtml, true));
        entries.push(("OEBPS/Images/cover.jpg", &jpg, false));
        entries.push(("OEBPS/Text/preface.xhtml", preface, true));
        entries.push(("OEBPS/Text/copyright.xhtml", copy_xhtml, true));
    } else {
        entries.push(("OEBPS/Images/cover.png", &png, false));
    }

    build_zip(&entries)
}

#[test]
fn parses_epub_spine_order_titles_language_unicode_and_cover() {
    let dir = tempfile::tempdir().unwrap();
    let epub_wrapper = dir.path().join("wrapper.epub");
    fs::write(&epub_wrapper, sample_epub_bytes(true)).unwrap();

    let parsed = parse_epub(&epub_wrapper).unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Ngọn Hải Đăng 🌊"));
    assert_eq!(parsed.source_language.as_deref(), Some("vi-vn"));
    let cover = parsed.cover.as_ref().unwrap();
    assert_eq!(cover.format, CoverFormat::Jpeg);
    assert_eq!(cover.bytes, minimal_jpeg());
    let saved =
        reader_importer::import_book(&epub_wrapper, &dir.path().join("library"), "vi", "en")
            .unwrap();
    assert_eq!(
        fs::read(saved.join("source/cover.jpg")).unwrap(),
        cover.bytes
    );

    // Spine order: preface (linear=no -> included=false), ch1, ch2 (even though manifest had ch2 before ch1!).
    assert_eq!(parsed.chapters.len(), 3);
    assert_eq!(parsed.chapters[0].title, "Lời tựa");
    assert!(!parsed.chapters[0].included);
    assert_eq!(parsed.chapters[1].title, "Chương 1: Khởi hành");
    assert!(parsed.chapters[1].included);
    assert!(
        parsed.chapters[1]
            .text
            .contains("Dòng đầu tiên — tiếng Việt chuẩn Unicode 🌊.")
    );
    assert!(!parsed.chapters[1].text.contains("Hidden text"));
    assert!(parsed.chapters[1].text.contains("Thử nghiệm\nxuống dòng."));

    assert_eq!(parsed.chapters[2].title, "Chương 2: Hải đăng & Sóng");
    assert!(
        parsed.chapters[2]
            .text
            .contains("第三章 初见。海が見える。")
    );
    assert!(!parsed.chapters[2].text.contains("うみ"));
    assert!(
        parsed.chapters[2]
            .text
            .contains("  Pre line 1\n  Pre line 2")
    );

    // Test cover-image PNG property discovery
    let epub_png = dir.path().join("png_cover.epub");
    fs::write(&epub_png, sample_epub_bytes(false)).unwrap();
    let meta = read_epub_metadata(&epub_png, true).unwrap();
    assert_eq!(meta.title.as_deref(), Some("Ngọn Hải Đăng"));
    assert_eq!(meta.source_language.as_deref(), Some("vi"));
    assert_eq!(meta.cover.as_ref().unwrap().format, CoverFormat::Png);
    assert_eq!(meta.cover.as_ref().unwrap().bytes, minimal_png());
}

#[test]
fn rejects_epub_security_violations_encryption_traversal_entities_and_limits() {
    let dir = tempfile::tempdir().unwrap();
    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
  <manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;

    // 1. DRM marker
    let drm_epub = dir.path().join("drm.epub");
    fs::write(
        &drm_epub,
        build_zip(&[
            ("META-INF/rights.xml", b"<rights/>", true),
            ("META-INF/container.xml", container, true),
            ("content.opf", opf, true),
        ]),
    )
    .unwrap();
    assert!(
        parse_epub(&drm_epub)
            .unwrap_err()
            .to_string()
            .contains("DRM")
    );

    // 2. Unsupported encryption algorithm
    let enc_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#">
    <EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/>
    <CipherData><CipherReference URI="ch1.xhtml"/></CipherData>
  </EncryptedData>
</encryption>"#;
    let enc_epub = dir.path().join("enc.epub");
    fs::write(
        &enc_epub,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("META-INF/encryption.xml", enc_xml, true),
            ("content.opf", opf, true),
            ("ch1.xhtml", b"cipher", true),
        ]),
    )
    .unwrap();
    assert!(
        parse_epub(&enc_epub)
            .unwrap_err()
            .to_string()
            .contains("Encrypted")
    );

    // 3. Path traversal in OPF
    let trav_opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
  <manifest><item id="c1" href="../escape.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    let trav_epub = dir.path().join("trav.epub");
    fs::write(
        &trav_epub,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("content.opf", trav_opf, true),
        ]),
    )
    .unwrap();
    assert!(
        parse_epub(&trav_epub)
            .unwrap_err()
            .to_string()
            .contains("escapes")
    );

    // 4. UTF-16 XML entity injection
    let entity_str = "<!DOCTYPE container [<!ENTITY pkg \"content.opf\">]><container><rootfiles><rootfile full-path=\"&pkg;\"/></rootfiles></container>";
    let mut utf16_bytes = vec![0xFF, 0xFE];
    for u in entity_str.encode_utf16() {
        utf16_bytes.extend_from_slice(&u.to_le_bytes());
    }
    let ent_epub = dir.path().join("entity.epub");
    fs::write(
        &ent_epub,
        build_zip(&[("META-INF/container.xml", &utf16_bytes, true)]),
    )
    .unwrap();
    assert!(
        parse_epub(&ent_epub)
            .unwrap_err()
            .to_string()
            .contains("Unsafe XML entity")
    );

    // 5. Decompression limit check (> MAX_DOC_BYTES = 32 MiB)
    let big_doc = vec![b'A'; 33 * 1024 * 1024];
    let big_epub = dir.path().join("big.epub");
    fs::write(
        &big_epub,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("content.opf", opf, true),
            ("ch1.xhtml", &big_doc, true),
        ]),
    )
    .unwrap();
    let err = parse_epub(&big_epub).unwrap_err().to_string();
    assert!(err.contains("limit"), "unexpected error: {err}");
    assert_eq!(MAX_TOTAL_EPUB_BYTES, 256 * 1024 * 1024);
}

#[test]
fn parses_unicode_pdf_and_rejects_encrypted_malformed_and_scanned_pdfs() {
    let dir = tempfile::tempdir().unwrap();

    let pages: &[&[&str]] = &[
        &["Prologue", "The rain fell on the old town."],
        &[
            "Chapter 1: Dawn",
            "Chapter 1 was his favorite sentence.",
            "Café naïve 🌊.",
        ],
        &[
            "Chương 2: Khởi đầu",
            "Chương trình hôm nay vẫn tiếp tục.",
            "第三章 初见",
            "第一次见面的时候。",
        ],
    ];

    for compressed in [false, true] {
        let pdf_path = dir.path().join(format!("story_{compressed}.pdf"));
        fs::write(&pdf_path, build_tounicode_pdf(pages, compressed)).unwrap();
        let chapters = parse_pdf(&pdf_path).unwrap();
        let titles: Vec<&str> = chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Prologue",
                "Chapter 1: Dawn",
                "Chương 2: Khởi đầu",
                "第三章 初见"
            ]
        );
        assert!(chapters[1].text.contains("Café naïve 🌊."));
        assert!(
            chapters[2]
                .text
                .contains("Chương trình hôm nay vẫn tiếp tục.")
        );
        assert!(chapters[3].text.contains("第一次见面的时候。"));
        assert!(chapters.iter().all(|c| c.included));
    }

    // Encrypted PDF (patch trailer without altering earlier object byte offsets)
    let enc_pdf = dir.path().join("locked.pdf");
    let mut base = build_tounicode_pdf(&[&["Chapter 1", "Secret."]], false);
    let needle = b"/Root 1 0 R";
    let pos = base
        .windows(needle.len())
        .rposition(|w| w == needle)
        .unwrap();
    let replacement = b"/Root 1 0 R /Encrypt << /Filter /Standard /V 2 /R 3 >>";
    base.splice(pos..pos + needle.len(), replacement.iter().copied());
    fs::write(&enc_pdf, base).unwrap();
    assert!(
        parse_pdf(&enc_pdf)
            .unwrap_err()
            .to_string()
            .contains("password-protected")
    );

    // Malformed PDF
    let bad_pdf = dir.path().join("broken.pdf");
    fs::write(&bad_pdf, b"%PDF-1.7\nnot a valid pdf\n%%EOF").unwrap();
    assert!(
        parse_pdf(&bad_pdf)
            .unwrap_err()
            .to_string()
            .contains("malformed PDF")
    );

    // Image-only / no extractable text PDF
    let empty_pdf = dir.path().join("scan.pdf");
    fs::write(&empty_pdf, build_tounicode_pdf(&[&[]], false)).unwrap();
    assert!(
        parse_pdf(&empty_pdf)
            .unwrap_err()
            .to_string()
            .contains("no extractable text")
    );
}

#[test]
fn parses_txt_encodings_and_chapter_splitting() {
    let dir = tempfile::tempdir().unwrap();
    let utf16_path = dir.path().join("bilingual.txt");
    let sample = "Book Subtitle\nAuthor Name\n\n\
        Chapter 1: Dawn\nChapter 1 was his favorite sentence.\nNon-BMP \u{20000}.\n\n\
        Chương 2: Khởi đầu\nChương trình hôm nay vẫn tiếp tục.\n\n\
        第三章 初见\n第一次见面的时候。\n";
    let mut raw = vec![0xFF, 0xFE];
    for u in sample.encode_utf16() {
        raw.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&utf16_path, raw).unwrap();

    let chapters = parse_txt(&utf16_path, None).unwrap();
    assert_eq!(chapters.len(), 4);
    assert_eq!(
        chapters[0],
        DraftChapter {
            title: "Front Matter".into(),
            text: "Book Subtitle\nAuthor Name".into(),
            included: true,
        }
    );
    assert_eq!(chapters[1].title, "Chapter 1: Dawn");
    assert!(chapters[1].text.contains("Non-BMP \u{20000}."));
    assert_eq!(chapters[2].title, "Chương 2: Khởi đầu");
    assert_eq!(chapters[3].title, "第三章 初见");

    let plain = split_txt("Just a quiet paragraph.\nNo headings here.").unwrap();
    assert_eq!(plain[0].title, "Full Text");

    let cp1252_path = dir.path().join("legacy.txt");
    fs::write(&cp1252_path, b"Prologue\nCaf\xe9").unwrap();
    let cp_chapters = parse_txt(&cp1252_path, Some("cp1252")).unwrap();
    assert_eq!(cp_chapters[0].text, "Prologue\nCafé");

    let bad_utf8 = dir.path().join("bad.txt");
    fs::write(&bad_utf8, b"valid \xff\xfe\xfd").unwrap();
    assert!(parse_txt(&bad_utf8, None).is_err());
}

#[test]
fn validates_languages_and_refuses_overwrite_without_modifying_existing_books() {
    assert_eq!(normalize_source_language("en-US").unwrap(), "en");
    assert_eq!(normalize_source_language("vi_VN").unwrap(), "vi");
    assert_eq!(normalize_source_language("zh-Hans").unwrap(), "zh");
    assert_eq!(normalize_edition_language("en-gb").unwrap(), "en");
    assert!(normalize_source_language("original").is_err());
    assert!(normalize_source_language("und").is_err());
    assert!(normalize_source_language("").is_err());
    assert!(normalize_edition_language("xx").is_err());
    assert!(normalize_edition_language("original").is_err());

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Thư viện thử");
    fs::create_dir_all(&lib).unwrap();

    // Seed an unrelated existing book directory to verify zero mutation.
    let existing = lib.join("existing-book");
    fs::create_dir_all(&existing).unwrap();
    let sentinel_file = existing.join("marker.txt");
    fs::write(&sentinel_file, b"keep-me-intact").unwrap();

    let epub = dir.path().join("book.epub");
    let epub_bytes = sample_epub_bytes(true);
    fs::write(&epub, &epub_bytes).unwrap();

    // Refuse overwrite when project_dir_name already exists
    let err = import_book_with_options(
        &epub,
        &lib,
        ImportOptions {
            title: None,
            source_language: Some("vi"),
            target_language: "en",
            project_dir_name: Some("existing-book"),
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("already exists") || err.contains("overwrite"),
        "{err}"
    );
    assert_eq!(fs::read(&sentinel_file).unwrap(), b"keep-me-intact");

    let bad_src = dir.path().join("bad.epub");
    fs::write(&bad_src, b"not a zip").unwrap();
    assert!(import_book(&bad_src, &lib, "vi", "en").is_err());
    let entries: Vec<String> = fs::read_dir(&lib)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, ["existing-book"]);

    let created = import_book(&epub, &lib, "vi-VN", "en-US").unwrap();
    assert!(created.starts_with(&lib));
    assert!(created.join("project.db").is_file());
    assert!(created.join(".project.lock").is_file());
    assert!(created.join(".project-runs/catalog.sqlite3").is_file());
    assert_eq!(
        fs::read(created.join("source/original.epub")).unwrap(),
        epub_bytes
    );
    assert_eq!(fs::read(&sentinel_file).unwrap(), b"keep-me-intact");

    // Verify no leftover .importing-* or -wal files
    for entry in fs::read_dir(&lib).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".importing-"));
    }
    assert!(!created.join("project.db-wal").exists());

    let catalog = Connection::open(created.join(".project-runs/catalog.sqlite3")).unwrap();
    assert_eq!(
        catalog
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        catalog
            .prepare(
                "SELECT 1 FROM runs, allocation, metadata
                 WHERE number=1 AND active=1 AND main=1 AND id=1 AND highest=1
                 AND name='project_title' AND value=?"
            )
            .unwrap()
            .exists(["Ngọn Hải Đăng 🌊"])
            .unwrap()
    );
    drop(catalog);

    let expected_sha = format!("{:x}", Sha256::digest(&epub_bytes));
    let db = Connection::open(created.join("project.db")).unwrap();
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        12
    );
    assert_eq!(
        db.query_row(
            "SELECT source_path, source_sha256 FROM volumes WHERE id=1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        )
        .unwrap(),
        ("source/original.epub".to_owned(), expected_sha)
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM active_chapters", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        db.query_row(
            "SELECT value FROM settings WHERE name='target_language'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "en"
    );
    assert_eq!(
        db.query_row(
            "SELECT value FROM settings WHERE name='volume_source_language:1'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "vi"
    );
    drop(db);

    fs::remove_dir_all(&existing).unwrap();
    let loaded = reader_storage::library(&lib).unwrap();
    assert!(loaded.unavailable.is_empty(), "{:?}", loaded.unavailable);
    assert_eq!(loaded.books.len(), 1);
    let book = &loaded.books[0];
    assert_eq!(book.title, "Ngọn Hải Đăng 🌊");
    // Only 2 chapters have included=1
    assert_eq!(book.chapters.len(), 2);
    assert_eq!(book.chapters[0].title, "Chương 1: Khởi hành");
    assert_eq!(book.chapters[0].source_language, "vi");
    let reading = book.read(book.chapters[0].id, "original").unwrap();
    assert!(
        reading.rows[0]
            .source
            .contains("Dòng đầu tiên — tiếng Việt chuẩn Unicode 🌊.")
    );
}

#[test]
fn cancelling_before_publication_discards_the_staged_project() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let library = dir.path().join("library");
    let source = dir.path().join("book.txt");
    fs::write(&source, "Chapter 1\nHello.")?;
    let control = ImportControl {
        checkpoint: &|_, _| {
            assert!(!library.join("book").exists());
            let stage = fs::read_dir(&library)?
                .next()
                .expect("staged project")?
                .path();
            assert!(stage.join("project.db").is_file());
            assert!(stage.join(".project-runs/catalog.sqlite3").is_file());
            anyhow::bail!("cancelled before publication")
        },
        ..Default::default()
    };
    let options = ImportOptions {
        title: None,
        source_language: Some("en"),
        target_language: "vi",
        project_dir_name: Some("book"),
    };
    let err = import_book_controlled(&source, &library, options, &control).unwrap_err();
    assert_eq!(err.to_string(), "cancelled before publication");
    assert!(fs::read_dir(&library)?.next().is_none());
    Ok(())
}

#[test]
fn append_volume_and_python_project_reopen_v12_compatibility() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("private_test_library");
    let epub_path = dir.path().join("vol1.epub");
    let pdf_path = dir.path().join("vol2.pdf");
    let epub_bytes = sample_epub_bytes(false);
    let pdf_bytes = build_tounicode_pdf(
        &[&["Chương 1: Tập hai", "Nội dung PDF bằng tiếng Việt."]],
        true,
    );
    fs::write(&epub_path, &epub_bytes).unwrap();
    fs::write(&pdf_path, &pdf_bytes).unwrap();

    let project_root = import_book(&epub_path, &lib, "vi", "en").unwrap();

    // Duplicate source file must be rejected
    assert!(append_volume(&project_root, &epub_path, Some("vi")).is_err());

    let vol2_id = append_volume(&project_root, &pdf_path, Some("vi")).unwrap();
    assert_eq!(vol2_id, 2);
    assert_eq!(
        fs::read(project_root.join("source/volume-0002.pdf")).unwrap(),
        pdf_bytes
    );

    let loaded = reader_storage::library(&lib).unwrap();
    assert!(loaded.unavailable.is_empty(), "{:?}", loaded.unavailable);
    assert_eq!(loaded.books[0].chapters.len(), 3);
    assert_eq!(loaded.books[0].chapters[2].volume, 2);
    assert_eq!(loaded.books[0].chapters[2].title, "Chương 1: Tập hai");

    let script = r#"
import sqlite3, sys, tempfile
from pathlib import Path
from story_audiobook.projects.store import Project
from story_audiobook.projects import editions, project_library
from story_audiobook.projects.importers import DraftChapter

root = Path(sys.argv[1])
assert project_library.display_title(root) == "Ngọn Hải Đăng"
with Project(root) as p:
    assert p.db.execute("PRAGMA user_version").fetchone()[0] == 12
    assert p.db.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
    assert not p.db.execute("PRAGMA foreign_key_check").fetchall()
    vols = p.volumes()
    assert len(vols) == 2, vols
    assert [v.id for v in vols] == [1, 2]
    chaps = p.chapters()
    assert len(chaps) == 3, chaps
    assert [c.volume_id for c in chaps] == [1, 1, 2]
    assert editions.selected_edition_language(p) == "en"
    assert editions.volume_source_info(p, 1).language == "vi"
    assert editions.volume_source_info(p, 2).language == "vi"
    summary = project_library.progress_summary(root)
    assert "2 tập" in summary and "3 chương" in summary, summary
    rust_objects = {
        (t, n)
        for t, n in p.db.execute(
            "SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'"
        ).fetchall()
    }

with tempfile.TemporaryDirectory() as py_tmp:
    py_lib = Path(py_tmp)
    py_proj = project_library.create_named(py_lib, "Py Reference")
    try:
        src = py_lib / "ref.txt"
        src.write_text("Chapter 1\nHello.", encoding="utf-8")
        py_proj.append_volume(src, [DraftChapter("Chapter 1", "Chapter 1\nHello.")])
        py_objects = {
            (t, n)
            for t, n in py_proj.db.execute(
                "SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'"
            ).fetchall()
        }
    finally:
        py_proj.close()

missing = py_objects - rust_objects
assert not missing, f"Rust v12 DB missing schema objects vs Python: {missing}"
print("PYTHON_REOPEN_OK")
"#;

    let out = reference::command()
        .args(["-c", script])
        .arg(&project_root)
        .output()
        .expect("failed to invoke python for Project reopen test");
    assert!(
        out.status.success(),
        "Python Project reopen failed.\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("PYTHON_REOPEN_OK"),
        "Unexpected python stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // Ensure held .project.lock blocks append_volume
    {
        let lock_file = fs::File::options()
            .read(true)
            .write(true)
            .open(project_root.join(".project.lock"))
            .unwrap();
        lock_file.try_lock().unwrap();
        let vol3 = dir.path().join("vol3.txt");
        fs::write(&vol3, "Chapter 1\nBlocked by lock.").unwrap();
        assert!(append_volume(&project_root, &vol3, Some("en")).is_err());
    }

    assert_eq!(parse_book(&epub_path).unwrap().chapters.len(), 2);
    assert_eq!(parse_book(&pdf_path).unwrap().chapters.len(), 1);
    let unknown = dir.path().join("book.mobi");
    fs::write(&unknown, b"mobi").unwrap();
    assert!(parse_book(&unknown).is_err());
}

#[test]
fn parses_pdf_with_xref_stream_and_objstm_and_guide_nav_covers() {
    let dir = tempfile::tempdir().unwrap();

    // Build a PDF 1.5 with /Type /ObjStm and /Type /XRef stream
    let obj1 = b"<< /Type /Catalog /Pages 2 0 R >>";
    let obj2 = b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
    let obj3 =
        b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>";
    let obj4 = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let stm_header_entries = [
        obj1.as_slice(),
        obj2.as_slice(),
        obj3.as_slice(),
        obj4.as_slice(),
    ];
    let mut header = String::new();
    let mut body = Vec::new();
    for (idx, bytes) in stm_header_entries.iter().enumerate() {
        header.push_str(&format!("{} {} ", idx + 1, body.len()));
        body.extend_from_slice(bytes);
        body.push(b'\n');
    }
    let first = header.len();
    let mut objstm_raw = header.into_bytes();
    objstm_raw.extend_from_slice(&body);
    let mut z_objstm = ZlibEncoder::new(Vec::new(), Compression::default());
    z_objstm.write_all(&objstm_raw).unwrap();
    let objstm_comp = z_objstm.finish().unwrap();

    let content_raw =
        b"BT /F1 12 Tf 72 720 Td (Chapter 1: Compressed) Tj 0 -20 Td (Caf\xe9 line.) Tj ET";

    let mut pdf = b"%PDF-1.5\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let off5 = pdf.len();
    pdf.extend_from_slice(
        format!("5 0 obj\n<< /Length {} >>\nstream\n", content_raw.len()).as_bytes(),
    );
    pdf.extend_from_slice(content_raw);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    let off6 = pdf.len();
    pdf.extend_from_slice(
        format!(
            "6 0 obj\n<< /Type /ObjStm /N 4 /First {first} /Length {} /Filter /FlateDecode >>\nstream\n",
            objstm_comp.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&objstm_comp);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    let off7 = pdf.len();
    let mut xref_rows = Vec::new();
    let push_row = |buf: &mut Vec<u8>, f0: u8, f1: u32, f2: u16| {
        buf.push(f0);
        buf.extend_from_slice(&f1.to_be_bytes());
        buf.extend_from_slice(&f2.to_be_bytes());
    };
    push_row(&mut xref_rows, 0, 0, 65535); // 0: free
    push_row(&mut xref_rows, 2, 6, 0); // 1: compressed in 6 idx 0
    push_row(&mut xref_rows, 2, 6, 1); // 2: compressed in 6 idx 1
    push_row(&mut xref_rows, 2, 6, 2); // 3: compressed in 6 idx 2
    push_row(&mut xref_rows, 2, 6, 3); // 4: compressed in 6 idx 3
    push_row(&mut xref_rows, 1, off5 as u32, 0); // 5: normal
    push_row(&mut xref_rows, 1, off6 as u32, 0); // 6: normal
    push_row(&mut xref_rows, 1, off7 as u32, 0); // 7: xref stream itself

    pdf.extend_from_slice(
        format!(
            "7 0 obj\n<< /Type /XRef /Size 8 /W [1 4 2] /Root 1 0 R /Length {} >>\nstream\n",
            xref_rows.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&xref_rows);
    pdf.extend_from_slice(b"\nendstream\nendobj\nstartxref\n");
    pdf.extend_from_slice(format!("{off7}\n%%EOF\n").as_bytes());

    let objstm_pdf = dir.path().join("objstm.pdf");
    fs::write(&objstm_pdf, &pdf).unwrap();
    let chapters = parse_pdf(&objstm_pdf).unwrap();
    assert_eq!(chapters.len(), 1);
    assert_eq!(chapters[0].title, "Chapter 1: Compressed");
    assert!(chapters[0].text.contains("Café line."));

    // Test EPUB nav landmarks cover discovery + spoofed PNG rejection
    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <metadata>
    <dc:language>en</dc:language>
    <meta name="cover" content="bad-cover"/>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="bad-cover" href="bad.png" media-type="image/png"/>
    <item id="real-cover" href="real.png" media-type="image/png"/>
    <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    let nav = br#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <nav epub:type="toc"><ol><li><a href="c1.xhtml">Chapter One</a></li></ol></nav>
  <nav epub:type="landmarks"><ol><li><a epub:type="cover" href="real.png">Cover</a></li></ol></nav>
</body>
</html>"#;
    let c1 =
        br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Hello world.</p></body></html>"#;
    let png = minimal_png();
    let landmark_epub = dir.path().join("landmark_cover.epub");
    fs::write(
        &landmark_epub,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("content.opf", opf, true),
            ("nav.xhtml", nav, true),
            ("c1.xhtml", c1, true),
            ("bad.png", b"NOT_A_PNG", false),
            ("real.png", &png, false),
        ]),
    )
    .unwrap();
    let meta = read_epub_metadata(&landmark_epub, true).unwrap();
    assert_eq!(meta.cover.as_ref().unwrap().format, CoverFormat::Png);
    assert_eq!(meta.cover.as_ref().unwrap().bytes, png);
}
