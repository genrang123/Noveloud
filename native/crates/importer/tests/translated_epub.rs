use crc32fast::Hasher;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use reader_importer::translated_epub::{
    ChapterKind, ChapterTranslation, Document, ExportMode, ExportRequest, ExportStrategy,
    MAX_XML_DEPTH, MergeBarrier, PreservationIssueKind, UnitKind, UnitTranslation,
};
use reader_importer::{BudgetedZipReader, CoverFormat, parse_epub, read_epub_metadata};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;

fn minimal_png() -> Vec<u8> {
    vec![
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ]
}

fn minimal_jpeg() -> Vec<u8> {
    vec![
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0xff, 0xd9,
    ]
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
        let flags: u16 = if name == "mimetype" { 0 } else { 1 << 11 };

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x0021u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes());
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

fn rich_epub3_fixture() -> Vec<u8> {
    rich_epub3_with_scene(&minimal_jpeg(), false)
}

fn rich_epub3_with_scene(scene: &[u8], deflate: bool) -> Vec<u8> {
    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

    let opf = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>
    <dc:title id="t1">灯塔彼岸</dc:title>
    <meta refines="#t1" property="title-type">main</meta>
    <dc:creator>林青</dc:creator>
    <dc:language>zh-CN</dc:language>
    <dc:publisher>海风社</dc:publisher>
    <dc:description>关于海与灯塔的故事。</dc:description>
    <dc:subject>Fantasy</dc:subject>
    <dc:rights>All rights reserved</dc:rights>
    <meta property="dcterms:modified">2025-10-01T00:00:00Z</meta>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="css" href="Styles/book.css" media-type="text/css"/>
    <item id="font1" href="Fonts/serif.woff2" media-type="font/woff2"/>
    <item id="cover-img" href="Images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="scene1" href="Images/scene01.png" media-type="image/png"/>
    <item id="scene2" href="Images/scene02.jpg" media-type="image/jpeg"/>
    <item id="cover-page" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch128.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="Text/ch129.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="cover-page"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
  <guide>
    <reference type="cover" title="Cover" href="Text/cover.xhtml"/>
  </guide>
</package>"##
        .as_bytes();

    let nav = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN" lang="zh-CN">
<head><title>灯塔彼岸</title></head>
<body>
  <nav epub:type="toc" id="toc">
    <h1>目录</h1>
    <ol>
      <li><a href="Text/ch128.xhtml">第128章 突破</a></li>
      <li><a href="Text/ch129.xhtml#sec2">第129章 远航</a></li>
    </ol>
  </nav>
  <nav epub:type="landmarks">
    <ol>
      <li><a epub:type="cover" href="Text/cover.xhtml">Cover</a></li>
    </ol>
  </nav>
</body>
</html>"##
        .as_bytes();

    let ncx = r##"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:11111111-2222-3333-4444-555555555555"/></head>
  <docTitle><text>灯塔彼岸</text></docTitle>
  <docAuthor><text>林青</text></docAuthor>
  <navMap>
    <navPoint id="np1" playOrder="1">
      <navLabel><text>第128章 突破</text></navLabel>
      <content src="Text/ch128.xhtml"/>
    </navPoint>
    <navPoint id="np2" playOrder="2">
      <navLabel><text>第129章 远航</text></navLabel>
      <content src="Text/ch129.xhtml#sec2"/>
    </navPoint>
  </navMap>
</ncx>"##
        .as_bytes();

    let cover_xhtml = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Cover</title></head>
<body epub:type="cover"><div class="cover"><img src="../Images/cover.png" alt="Cover"/></div></body>
</html>"##
        .as_bytes();

    let ch128 = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN" lang="zh-CN">
<head>
  <title>第128章 突破</title>
  <link rel="stylesheet" type="text/css" href="../Styles/book.css"/>
</head>
<body>
  <h1 id="ch128">第128章 突破</h1>
  <p class="dup">第128章 突破</p>
  <div class="illus">
    <p>[图片加载失败]</p>
    <img src="../Images/scene01.png" alt="Scene 1"/>
  </div>
  <p id="p1">萧炎缓缓睁开了双眼。<a epub:type="noteref" href="#fn1" id="ref1"><sup>[1]</sup></a></p>
  <p id="p2">[图片加载失败]<img src="../Images/scene02.jpg" alt="Scene 2"/>他低声说道：“图片无法加载，快看 https://clue.example/map 。”</p>
  <p id="p3"><em>风从海面吹过。</em></p>
  <p id="p4">继续阅读 <a href="ch129.xhtml#sec2">下一章</a> 吧。</p>
  <p id="p5">点击进入下一页广告推荐</p>
  <aside epub:type="footnote" id="fn1">
    <p>注：此处描写斗气突破。<a epub:type="backlink" href="#ref1">↩</a></p>
  </aside>
</body>
</html>"##
        .as_bytes();

    let ch129 = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN" lang="zh-CN">
<head><title>第129章 远航</title></head>
<body>
  <h1 id="sec2">第129章 远航</h1>
  <p>第一行<br/>第一行</p>
  <hr/>
  <p>海面恢复平静。</p>
</body>
</html>"##
        .as_bytes();

    let png = minimal_png();
    let css = b"body { color: #222; } .dup { font-weight: bold; }";
    let font = b"wOF2-synthetic-font-bytes";

    build_zip(&[
        ("mimetype", b"application/epub+zip", false),
        ("META-INF/container.xml", container, true),
        ("OEBPS/package.opf", opf, true),
        ("OEBPS/nav.xhtml", nav, true),
        ("OEBPS/toc.ncx", ncx, true),
        ("OEBPS/Styles/book.css", css, true),
        ("OEBPS/Fonts/serif.woff2", font, false),
        ("OEBPS/Images/cover.png", &png, false),
        ("OEBPS/Images/scene01.png", &png, false),
        ("OEBPS/Images/scene02.jpg", scene, deflate),
        ("OEBPS/Text/cover.xhtml", cover_xhtml, true),
        ("OEBPS/Text/ch128.xhtml", ch128, true),
        ("OEBPS/Text/ch129.xhtml", ch129, true),
    ])
}

#[test]
fn export_copies_large_deflated_image_and_rebuild_uses_signature_over_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.epub");
    let mut image = b"RIFF1234WEBP".to_vec();
    image.resize(2 * 1024 * 1024, 0x42);
    fs::write(&source, rich_epub3_with_scene(&image, true)).unwrap();
    let doc = Document::open(&source).unwrap();

    for (mode, path) in [
        (ExportMode::PreserveOnly, "OEBPS/Images/scene02.jpg"),
        (ExportMode::RebuildStandard, "OEBPS/Images/img_0003.webp"),
    ] {
        let dest = dir.path().join(format!("{mode:?}.epub"));
        let mut request = ExportRequest::new(vec![]);
        request.mode = mode;
        let report = doc.export(&dest, &request).unwrap();
        assert_eq!(report.preserved_images, 3);
        assert_eq!(
            report.output_sha256,
            format!("{:x}", Sha256::digest(fs::read(&dest).unwrap()))
        );
        let mut zip = BudgetedZipReader::open(&dest, 4 * 1024 * 1024, image.len()).unwrap();
        assert!(zip.read(path, image.len()).unwrap() == image);
    }
}

#[test]
fn corrupt_image_after_signature_fails_export_without_replacing_destination() {
    let mut jpeg = minimal_jpeg();
    jpeg.resize(128 * 1024, 0x42);
    let mut bytes = rich_epub3_with_scene(&jpeg, false);
    let marker = minimal_jpeg();
    let pos = bytes
        .windows(marker.len())
        .position(|w| w == marker)
        .unwrap();
    bytes[pos + jpeg.len() - 1] ^= 1;
    assert_export_rejected(
        &bytes,
        None,
        "CRC-32 mismatch in ZIP entry: OEBPS/Images/scene02.jpg",
    );
}

#[test]
fn rejects_changed_source_even_when_the_replacement_has_valid_crcs_and_same_length() {
    let mut jpeg = minimal_jpeg();
    jpeg[5] ^= 1;
    let replacement = rich_epub3_with_scene(&jpeg, false);
    let original = rich_epub3_fixture();
    assert_eq!(original.len(), replacement.len());
    assert_export_rejected(&original, Some(&replacement), "Source EPUB changed");
}

#[test]
fn rejects_short_or_long_deflated_images_without_publishing_partial_output() {
    let mut image = minimal_jpeg();
    image.resize(128 * 1024, 0x42);
    let mut bytes = rich_epub3_with_scene(&image, true);
    let name = b"OEBPS/Images/scene02.jpg";
    let header = bytes
        .windows(46 + name.len())
        .position(|w| w.starts_with(b"PK\x01\x02") && &w[46..] == name)
        .unwrap();
    for declared in [image.len() as u32 - 1, image.len() as u32 + 1] {
        bytes[header + 24..header + 28].copy_from_slice(&declared.to_le_bytes());
        assert_export_rejected(
            &bytes,
            None,
            "Archive member size mismatch for OEBPS/Images/scene02.jpg",
        );
    }
}

fn assert_export_rejected(bytes: &[u8], replacement: Option<&[u8]>, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.epub");
    let dest = dir.path().join("existing.epub");
    fs::write(&source, bytes).unwrap();
    fs::write(&dest, b"original").unwrap();
    let doc = Document::open(&source).unwrap();
    if let Some(replacement) = replacement {
        fs::write(&source, replacement).unwrap();
    }

    for mode in [ExportMode::PreserveOnly, ExportMode::RebuildStandard] {
        let mut request = ExportRequest::new(vec![]);
        request.mode = mode;
        request.overwrite = true;
        let error = doc.export(&dest, &request).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

#[test]
fn epub3_preserves_structure_images_links_footnotes_metadata_nav_ncx() {
    let dir = tempfile::tempdir().unwrap();
    let src_path = dir.path().join("source_v3.epub");
    let out_path = dir.path().join("translated_v3.epub");
    fs::write(&src_path, rich_epub3_fixture()).unwrap();

    let doc1 = Document::open(&src_path).unwrap();
    let doc2 = Document::open(&src_path).unwrap();

    // Stable deterministic IDs across re-opens.
    assert!(!doc1.needs_rebuild());
    assert_eq!(doc1.epub_version(), "3.0");
    assert_eq!(doc1.metadata().title.as_deref(), Some("灯塔彼岸"));
    assert_eq!(doc1.metadata().author.as_deref(), Some("林青"));
    assert_eq!(doc1.metadata().language.as_deref(), Some("zh-cn"));
    assert_eq!(doc1.metadata().publisher.as_deref(), Some("海风社"));
    assert_eq!(
        doc1.metadata().cover_href.as_deref(),
        Some("OEBPS/Images/cover.png")
    );
    assert_eq!(doc1.chapters().len(), 3);
    assert_eq!(doc1.chapters()[0].kind, ChapterKind::Cover);
    assert!(!doc1.chapters()[0].included);

    let ch1 = &doc1.chapters()[1];
    assert_eq!(ch1.title(), "第128章 突破");
    assert!(ch1.included);
    assert_eq!(ch1.unit_ids(), doc2.chapters()[1].unit_ids());
    assert_eq!(ch1.images.len(), 2);
    assert!(ch1.images.iter().all(|i| i.valid_in_archive));
    assert_eq!(ch1.footnotes.len(), 1);
    assert_eq!(ch1.footnotes[0].id.as_deref(), Some("fn1"));

    // Verify all suspected-junk lines AND valid story dialogue are retained for AI per Q50.
    let texts: Vec<&str> = ch1.units().iter().map(|u| u.text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "第128章 突破",
            "第128章 突破",
            "[图片加载失败]",
            "萧炎缓缓睁开了双眼。",
            "[图片加载失败]",
            "他低声说道：“图片无法加载，快看 https://clue.example/map 。”",
            "风从海面吹过。",
            "继续阅读",
            "下一章",
            "吧。",
            "点击进入下一页广告推荐",
            "注：此处描写斗气突破。",
        ]
    );
    assert_eq!(ch1.units()[0].kind, UnitKind::Heading(1));
    assert_eq!(ch1.units()[1].barrier_before, None);
    assert_eq!(ch1.units()[3].barrier_before, Some(MergeBarrier::Image));
    assert!(ch1.units()[3].has_image_before);
    assert_eq!(ch1.units()[4].barrier_before, Some(MergeBarrier::Footnote));
    assert_eq!(ch1.units()[5].barrier_before, Some(MergeBarrier::Image));
    assert_eq!(ch1.units()[8].kind, UnitKind::Link);
    assert_eq!(
        ch1.units()[8].link_href.as_deref(),
        Some("ch129.xhtml#sec2")
    );
    assert_eq!(ch1.units()[11].kind, UnitKind::Footnote);
    assert_eq!(ch1.units()[11].barrier_before, Some(MergeBarrier::Footnote));

    // Build validated translations for chapter 1 (ch128) and chapter 2 (ch129).
    let u = &ch1.units;
    let ch1_edits = ChapterTranslation::new(
        1,
        vec![
            UnitTranslation::merge(
                [&u[0].id, &u[1].id],
                "Chương 128. Đột phá",
                Some("Gộp hai tiêu đề chương trùng nhau".into()),
            ),
            UnitTranslation::omit([&u[2].id], "Thông báo lỗi tải ảnh"),
            UnitTranslation::translate(&u[3].id, "Tiêu Viêm chậm rãi mở hai mắt <với & khí thế>."),
            UnitTranslation::omit([&u[4].id], "Thông báo lỗi ảnh cạnh thẻ ảnh thật"),
            UnitTranslation::translate(
                &u[5].id,
                "Anh nói khẽ: \"Ảnh không tải được, mau xem https://clue.example/map .\"",
            ),
            UnitTranslation::translate(&u[6].id, "Gió thổi qua mặt biển."),
            UnitTranslation::translate(&u[7].id, "Đọc tiếp"),
            UnitTranslation::translate(&u[8].id, "chương sau"),
            UnitTranslation::translate(&u[9].id, "nhé."),
            UnitTranslation::omit([&u[10].id], "Dòng quảng cáo mời bấm trang tiếp"),
            UnitTranslation::translate(
                &u[11].id,
                "Chú thích: Miêu tả khoảnh khắc đột phá đấu khí.",
            ),
        ],
    );

    let preview = doc1.validate_chapter(&ch1_edits).unwrap();
    assert_eq!(preview.title, "Chương 128. Đột phá");
    assert_eq!(preview.merged_count, 2);
    assert_eq!(preview.omitted_count, 3);
    assert_eq!(preview.translated_count, 7);
    assert_eq!(preview.preserved_images, 2);
    assert!(!preview.text.contains("[图片加载失败]"));
    assert!(preview.text.contains("https://clue.example/map"));

    let ch2 = &doc1.chapters()[2];
    let u2 = &ch2.units;
    assert_eq!(u2.len(), 4);
    assert_eq!(u2[2].barrier_before, None); // <br/> is mergeable!
    assert_eq!(u2[3].barrier_before, Some(MergeBarrier::Structural)); // <hr/> blocks merge!
    let ch2_edits = ChapterTranslation::new(
        2,
        vec![
            UnitTranslation::translate(&u2[0].id, "Chương 129. Ra khơi"),
            UnitTranslation::merge(
                [&u2[1].id, &u2[2].id],
                "Dòng đầu đã gộp qua thẻ br.",
                Some("Gộp dòng lặp qua thẻ xuống dòng".into()),
            ),
            UnitTranslation::translate(&u2[3].id, "Mặt biển trở lại yên bình."),
        ],
    );

    let mut req = ExportRequest::new(vec![ch1_edits, ch2_edits]);
    req.target_language = Some("vi".into());
    req.title = Some("Ngọn Hải Đăng Bờ Kia".into());
    req.mode = ExportMode::PreserveOnly;

    let report = doc1.export(&out_path, &req).unwrap();
    assert_eq!(report.strategy, ExportStrategy::PreservedInPlace);
    assert_eq!(report.translated_chapters, 2);
    assert_eq!(report.preserved_images, 3); // cover.png + scene01.png + scene02.jpg
    assert!(report.issues.is_empty());

    // Source file must remain completely untouched.
    assert_eq!(
        Document::open(&src_path).unwrap().source_sha256(),
        doc1.source_sha256()
    );

    // Inspect raw output archive entries directly.
    let mut zip = BudgetedZipReader::open(&out_path, 64 * 1024 * 1024, 64 * 1024 * 1024).unwrap();
    assert_eq!(zip.read("mimetype", 64).unwrap(), b"application/epub+zip");
    assert_eq!(
        zip.read("OEBPS/Fonts/serif.woff2", 1024).unwrap(),
        b"wOF2-synthetic-font-bytes"
    );
    assert_eq!(
        zip.read("OEBPS/Styles/book.css", 1024).unwrap(),
        b"body { color: #222; } .dup { font-weight: bold; }"
    );
    assert_eq!(
        zip.read("OEBPS/Images/scene01.png", 4096).unwrap(),
        minimal_png()
    );
    assert_eq!(
        zip.read("OEBPS/Images/scene02.jpg", 4096).unwrap(),
        minimal_jpeg()
    );

    let out_ch1 = String::from_utf8(zip.read("OEBPS/Text/ch128.xhtml", 65536).unwrap()).unwrap();
    assert!(out_ch1.contains(r#"<h1 id="ch128">Chương 128. Đột phá</h1>"#));
    assert!(!out_ch1.contains(r#"<p class="dup">"#));
    assert!(!out_ch1.contains("[图片加载失败]"));
    assert!(!out_ch1.contains("广告推荐"));
    assert!(out_ch1.contains(r#"<img src="../Images/scene01.png" alt="Scene 1"/>"#));
    assert!(out_ch1.contains(r#"<img src="../Images/scene02.jpg" alt="Scene 2"/>"#));
    assert!(out_ch1.contains("&lt;với &amp; khí thế&gt;"));
    assert!(
        out_ch1.contains(r##"<a epub:type="noteref" href="#fn1" id="ref1"><sup>[1]</sup></a>"##)
    );
    assert!(out_ch1.contains(r#"<em>Gió thổi qua mặt biển.</em>"#));
    assert!(out_ch1.contains(r##"Đọc tiếp <a href="ch129.xhtml#sec2">chương sau</a> nhé."##));
    assert!(out_ch1.contains(r#"<aside epub:type="footnote" id="fn1">"#));
    assert!(out_ch1.contains(r##"<a epub:type="backlink" href="#ref1">↩</a>"##));
    assert!(out_ch1.contains(r#"xml:lang="vi""#));

    let out_ch2 = String::from_utf8(zip.read("OEBPS/Text/ch129.xhtml", 65536).unwrap()).unwrap();
    assert!(out_ch2.contains("<p>Dòng đầu đã gộp qua thẻ br.</p>"));
    assert!(!out_ch2.contains("<br/>"));

    let out_nav = String::from_utf8(zip.read("OEBPS/nav.xhtml", 65536).unwrap()).unwrap();
    assert!(out_nav.contains(r#"<a href="Text/ch128.xhtml">Chương 128. Đột phá</a>"#));
    assert!(out_nav.contains(r#"<a href="Text/ch129.xhtml#sec2">Chương 129. Ra khơi</a>"#));

    let out_ncx = String::from_utf8(zip.read("OEBPS/toc.ncx", 65536).unwrap()).unwrap();
    assert!(out_ncx.contains("<docTitle><text>Ngọn Hải Đăng Bờ Kia</text></docTitle>"));
    assert!(out_ncx.contains("<text>Chương 128. Đột phá</text>"));
    assert!(out_ncx.contains("<text>Chương 129. Ra khơi</text>"));

    // Verify full compatibility with existing public importer APIs!
    let parsed = parse_epub(&out_path).unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Ngọn Hải Đăng Bờ Kia"));
    assert_eq!(parsed.author.as_deref(), Some("林青"));
    assert_eq!(parsed.source_language.as_deref(), Some("vi"));
    assert_eq!(parsed.chapters.len(), 2);
    assert_eq!(parsed.chapters[0].title, "Chương 128. Đột phá");
    assert_eq!(parsed.chapters[1].title, "Chương 129. Ra khơi");

    let meta = read_epub_metadata(&out_path, true).unwrap();
    assert_eq!(meta.cover.unwrap().format, CoverFormat::Png);
}

#[test]
fn epub2_with_standard_doctypes_html_entities_and_obfuscated_font_preserves_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let src_path = dir.path().join("epub2.epub");
    let out_path = dir.path().join("epub2_vi.epub");

    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    let encryption = br#"<?xml version="1.0" encoding="utf-8"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#">
    <EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/>
    <CipherData><CipherReference URI="fonts/book.otf"/></CipherData>
  </EncryptedData>
</encryption>"#;

    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="id">urn:uuid:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee</dc:identifier>
    <dc:title>Old Sea</dc:title>
    <dc:creator>J. Doe</dc:creator>
    <dc:language>en-US</dc:language>
    <meta name="cover" content="cov"/>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="cov" href="cover.jpg" media-type="image/jpeg"/>
    <item id="fnt" href="fonts/book.otf" media-type="application/vnd.ms-opentype"/>
    <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="c1"/>
  </spine>
</package>"#;

    let ncx = br#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"/></head>
  <docTitle><text>Old Sea</text></docTitle>
  <navMap>
    <navPoint id="p1" playOrder="1">
      <navLabel><text>Chapter 1</text></navLabel>
      <content src="ch1.xhtml"/>
    </navPoint>
  </navMap>
</ncx>"#;

    let ch1 = br#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Chapter 1</title></head>
<body>
  <h1>Chapter 1</h1>
  <p>&ldquo;Hello&mdash;world,&rdquo;&nbsp;he whispered&hellip;</p>
</body>
</html>"#;

    let jpg = minimal_jpeg();
    fs::write(
        &src_path,
        build_zip(&[
            ("mimetype", b"application/epub+zip", false),
            ("META-INF/container.xml", container, true),
            ("META-INF/encryption.xml", encryption, true),
            ("content.opf", opf, true),
            ("toc.ncx", ncx, true),
            ("cover.jpg", &jpg, false),
            ("fonts/book.otf", b"obfuscated-font-payload", false),
            ("ch1.xhtml", ch1, true),
        ]),
    )
    .unwrap();

    let doc = Document::open(&src_path).unwrap();
    assert!(!doc.needs_rebuild());
    assert_eq!(doc.epub_version(), "2.0");
    assert_eq!(doc.metadata().cover_href.as_deref(), Some("cover.jpg"));
    let ch = &doc.chapters()[0];
    assert_eq!(
        ch.units[1].text,
        "\u{201C}Hello\u{2014}world,\u{201D}\u{00A0}he whispered\u{2026}"
    );

    let edits = ChapterTranslation::new(
        0,
        vec![
            UnitTranslation::translate(&ch.units[0].id, "Chương 1"),
            UnitTranslation::translate(&ch.units[1].id, "“Xin chào—thế giới,” anh thì thầm…"),
        ],
    );
    let mut req = ExportRequest::new(vec![edits]);
    req.target_language = Some("vi".into());
    req.title = Some("Biển Cũ".into());
    req.author = Some("J. Doe (Dịch)".into());
    req.mode = ExportMode::PreserveOnly;

    let report = doc.export(&out_path, &req).unwrap();
    assert_eq!(report.strategy, ExportStrategy::PreservedInPlace);

    let mut zip = BudgetedZipReader::open(&out_path, 64 * 1024 * 1024, 64 * 1024 * 1024).unwrap();
    assert_eq!(
        zip.read("fonts/book.otf", 1024).unwrap(),
        b"obfuscated-font-payload"
    );
    let out_ncx = String::from_utf8(zip.read("toc.ncx", 65536).unwrap()).unwrap();
    assert!(out_ncx.contains("<!DOCTYPE ncx PUBLIC"));
    assert!(out_ncx.contains("<text>Chương 1</text>"));

    let parsed = parse_epub(&out_path).unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Biển Cũ"));
    assert_eq!(parsed.author.as_deref(), Some("J. Doe (Dịch)"));
    assert_eq!(parsed.source_language.as_deref(), Some("vi"));
    assert_eq!(parsed.chapters[0].title, "Chương 1");
    assert_eq!(
        read_epub_metadata(&out_path, true)
            .unwrap()
            .cover
            .unwrap()
            .format,
        CoverFormat::Jpeg
    );
}

#[test]
fn validates_unit_ids_order_barriers_reasons_and_whole_chapter_deletion_guards() {
    let dir = tempfile::tempdir().unwrap();
    let src_path = dir.path().join("validate.epub");
    fs::write(&src_path, rich_epub3_fixture()).unwrap();
    let doc = Document::open(&src_path).unwrap();
    let ch1 = &doc.chapters()[1];
    let u = &ch1.units;

    let baseline = || -> Vec<UnitTranslation> {
        u.iter()
            .map(|unit| UnitTranslation::translate(&unit.id, format!("VI {}", unit.id)))
            .collect()
    };

    // 1. Unknown ID
    let mut edits = baseline();
    edits[0].source_ids = vec!["c9999-u9999".into()];
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("unknown unit ID")
    );

    // 2. Duplicate ID
    let mut edits = baseline();
    edits[1].source_ids = vec![u[0].id.clone()];
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("duplicate unit ID")
    );

    // 3. Missing ID
    let mut edits = baseline();
    edits.pop();
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("missing translation")
    );

    // 4. Out-of-order IDs
    let mut edits = baseline();
    edits.swap(0, 1);
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("out of order")
    );

    // 5. Merge across Image barrier (u[2] -> img -> u[3])
    let mut edits = baseline();
    edits.splice(
        2..=3,
        [UnitTranslation::merge(
            [&u[2].id, &u[3].id],
            "Illegal merge across image",
            Some("test".into()),
        )],
    );
    let err = doc
        .validate_chapter(&ChapterTranslation::new(1, edits))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Image barrier"), "unexpected error: {err}");

    // 6. Merge across Footnote barrier (u[10] -> aside#fn1 u[11])
    let mut edits = baseline();
    edits.splice(
        10..=11,
        [UnitTranslation::merge(
            [&u[10].id, &u[11].id],
            "Illegal merge into footnote",
            Some("test".into()),
        )],
    );
    let err = doc
        .validate_chapter(&ChapterTranslation::new(1, edits))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Footnote barrier"), "unexpected error: {err}");

    // 7. Merge across Link barrier (u[7] -> <a>u[8]</a>)
    let mut edits = baseline();
    edits.splice(
        7..=8,
        [UnitTranslation::merge(
            [&u[7].id, &u[8].id],
            "Illegal merge into link",
            Some("test".into()),
        )],
    );
    let err = doc
        .validate_chapter(&ChapterTranslation::new(1, edits))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Link barrier"), "unexpected error: {err}");

    // 8. Merge across Structural (<hr/>) barrier in ch2 (u2[2] -> <hr/> -> u2[3])
    let u2 = &doc.chapters()[2].units;
    let err = doc
        .validate_chapter(&ChapterTranslation::new(
            2,
            vec![
                UnitTranslation::translate(&u2[0].id, "Title"),
                UnitTranslation::translate(&u2[1].id, "Line"),
                UnitTranslation::merge([&u2[2].id, &u2[3].id], "Across hr", Some("test".into())),
            ],
        ))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Structural barrier"),
        "unexpected error: {err}"
    );

    // 9. Omit without reason / whitespace reason
    let mut edits = baseline();
    edits[2] = UnitTranslation::omit([&u[2].id], "   ");
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("non-empty reason")
    );

    // 10. Omit with non-empty text
    let mut edits = baseline();
    edits[2] = UnitTranslation {
        source_ids: vec![u[2].id.clone()],
        action: reader_importer::translated_epub::TranslationAction::Omit,
        text: "oops".into(),
        reason: Some("ad".into()),
    };
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("empty text")
    );

    // 11. Translate with empty text
    let mut edits = baseline();
    edits[0] = UnitTranslation::translate(&u[0].id, "   ");
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, edits))
            .unwrap_err()
            .to_string()
            .contains("cannot be empty")
    );

    // 12. Deleting entire story chapter is rejected by default
    let all_omitted: Vec<UnitTranslation> = u
        .iter()
        .map(|unit| UnitTranslation::omit([&unit.id], "trying to wipe chapter"))
        .collect();
    assert!(
        doc.validate_chapter(&ChapterTranslation::new(1, all_omitted))
            .unwrap_err()
            .to_string()
            .contains("refusing to omit all")
    );
}

#[test]
fn malformed_fixed_layout_script_and_svg_text_trigger_rebuild_standard_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let src_path = dir.path().join("messy.epub");
    let out_path = dir.path().join("rebuilt.epub");

    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="id">urn:uuid:99999999-aaaa-bbbb-cccc-dddddddddddd</dc:identifier>
    <dc:title>Messy Book</dc:title>
    <dc:creator>Author X</dc:creator>
    <dc:language>en</dc:language>
    <meta property="rendition:layout">pre-paginated</meta>
  </metadata>
  <manifest>
    <item id="cov" href="Images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="pic" href="Images/map.jpg" media-type="image/jpeg"/>
    <item id="c1" href="Text/c1.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="Text/c2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="c1"/>
    <itemref idref="c2"/>
  </spine>
</package>"#;

    // Chapter 1: Malformed HTML tag-soup (unclosed <img>, unescaped &) + valid image.
    let c1_soup = br#"<html><head><title>Part 1</title></head><body>
<h1>Part 1</h1>
<p>[Image failed to load]</p>
<img src="../Images/map.jpg" alt="Harbor Map">
<p>Fish & Chips on the pier.</p>
</body></html>"#;

    // Chapter 2: Valid XML, but contains <script> and fixed <svg><text>.
    let c2_script_svg = br#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Part 2</title></head>
<body>
  <script>alert("xss")</script>
  <h2>Part 2</h2>
  <svg xmlns="http://www.w3.org/2000/svg" width="100" height="40"><text x="10" y="20">Frame</text></svg>
  <p>Quiet waves.</p>
</body>
</html>"#;

    let png = minimal_png();
    let jpg = minimal_jpeg();
    fs::write(
        &src_path,
        build_zip(&[
            ("mimetype", b"application/epub+zip", false),
            ("META-INF/container.xml", container, true),
            ("OEBPS/content.opf", opf, true),
            ("OEBPS/Images/cover.png", &png, false),
            ("OEBPS/Images/map.jpg", &jpg, false),
            ("OEBPS/Text/c1.xhtml", c1_soup, true),
            ("OEBPS/Text/c2.xhtml", c2_script_svg, true),
        ]),
    )
    .unwrap();

    let doc = Document::open(&src_path).unwrap();
    assert!(doc.needs_rebuild());
    let kinds: Vec<PreservationIssueKind> =
        doc.preservation_issues().iter().map(|i| i.kind).collect();
    assert!(kinds.contains(&PreservationIssueKind::FixedLayout));
    assert!(kinds.contains(&PreservationIssueKind::MalformedXhtml));
    assert!(kinds.contains(&PreservationIssueKind::ActiveScript));
    assert!(kinds.contains(&PreservationIssueKind::SvgTextContent));

    let c1 = &doc.chapters()[0];
    let c2 = &doc.chapters()[1];
    let c1_tr = ChapterTranslation::new(
        0,
        vec![
            UnitTranslation::translate(&c1.units[0].id, "Phần 1"),
            UnitTranslation::omit([&c1.units[1].id], "Thông báo lỗi ảnh"),
            UnitTranslation::translate(&c1.units[2].id, "Cá & Khoai tây chiên trên cầu cảng."),
        ],
    );
    let c2_tr = ChapterTranslation::new(
        1,
        vec![
            UnitTranslation::translate(&c2.units[0].id, "Phần 2"),
            UnitTranslation::translate(&c2.units[1].id, "Sóng biển lặng yên."),
        ],
    );

    // PreserveOnly MUST refuse and advise RebuildStandard.
    let mut strict_req = ExportRequest::new(vec![c1_tr.clone(), c2_tr.clone()]);
    strict_req.target_language = Some("vi".into());
    strict_req.mode = ExportMode::PreserveOnly;
    let err = doc.export(&out_path, &strict_req).unwrap_err().to_string();
    assert!(err.contains("RebuildStandard"), "unexpected error: {err}");
    assert!(!out_path.exists());

    // RebuildStandard creates a clean, valid EPUB 3 (+ NCX) keeping cover & valid image and stripping scripts!
    let mut rebuild_req = ExportRequest::new(vec![c1_tr, c2_tr]);
    rebuild_req.target_language = Some("vi".into());
    rebuild_req.title = Some("Cuốn Sách Gọn Gàng".into());
    rebuild_req.mode = ExportMode::RebuildStandard;

    let report = doc.export(&out_path, &rebuild_req).unwrap();
    assert_eq!(report.strategy, ExportStrategy::RebuiltStandard);
    assert_eq!(report.preserved_images, 1);

    let reopened = Document::open(&out_path).unwrap();
    assert!(!reopened.needs_rebuild());
    assert_eq!(
        reopened.metadata().title.as_deref(),
        Some("Cuốn Sách Gọn Gàng")
    );
    assert_eq!(reopened.metadata().language.as_deref(), Some("vi"));
    assert!(reopened.metadata().cover_href.is_some());
    assert!(reopened.nav_path().is_some());
    assert!(reopened.ncx_path().is_some());
    assert_eq!(reopened.chapters().len(), 2);
    assert_eq!(reopened.chapters()[0].title(), "Phần 1");
    assert_eq!(reopened.chapters()[0].images.len(), 1);
    assert!(reopened.chapters()[0].images[0].valid_in_archive);
    assert!(!reopened.chapters()[0].text().contains("Image failed"));
    assert!(
        reopened.chapters()[0]
            .text()
            .contains("Cá & Khoai tây chiên")
    );

    // Verify scripts were completely stripped from rebuilt chapter 2.
    let mut zip = BudgetedZipReader::open(&out_path, 64 * 1024 * 1024, 64 * 1024 * 1024).unwrap();
    let ch2_out =
        String::from_utf8(zip.read(&reopened.chapters()[1].href, 65536).unwrap()).unwrap();
    assert!(!ch2_out.contains("<script"));

    // Standard importer also reads the rebuilt EPUB cleanly.
    let parsed = parse_epub(&out_path).unwrap();
    assert_eq!(parsed.chapters.len(), 2);
    assert_eq!(parsed.chapters[0].title, "Phần 1");
    assert_eq!(parsed.chapters[1].title, "Phần 2");
}

#[test]
fn rejects_zip_security_violations_drm_entities_depth_bombs_and_overwrite_guards() {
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
    let drm = dir.path().join("drm.epub");
    fs::write(
        &drm,
        build_zip(&[
            ("META-INF/rights.xml", b"<rights/>", true),
            ("META-INF/container.xml", container, true),
            ("content.opf", opf, true),
        ]),
    )
    .unwrap();
    assert!(
        Document::open(&drm)
            .unwrap_err()
            .to_string()
            .contains("DRM")
    );

    // 2. AES encrypted content
    let enc_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#">
    <EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/>
    <CipherData><CipherReference URI="ch1.xhtml"/></CipherData>
  </EncryptedData>
</encryption>"#;
    let enc = dir.path().join("enc.epub");
    fs::write(
        &enc,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("META-INF/encryption.xml", enc_xml, true),
            ("content.opf", opf, true),
            ("ch1.xhtml", b"cipher", true),
        ]),
    )
    .unwrap();
    assert!(
        Document::open(&enc)
            .unwrap_err()
            .to_string()
            .contains("Encrypted")
    );

    // 3. ZIP traversal
    let trav_zip = dir.path().join("trav_zip.epub");
    fs::write(
        &trav_zip,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("../escape.xhtml", b"<html/>", true),
        ]),
    )
    .unwrap();
    assert!(Document::open(&trav_zip).is_err());

    // 4. OPF manifest path escape & external HTTP URI
    for bad_href in ["../escape.xhtml", "https://evil.example/ch1.xhtml"] {
        let bad_opf = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
  <manifest><item id="c1" href="{bad_href}" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#
        );
        let p = dir.path().join("bad_manifest.epub");
        fs::write(
            &p,
            build_zip(&[
                ("META-INF/container.xml", container, true),
                ("content.opf", bad_opf.as_bytes(), true),
            ]),
        )
        .unwrap();
        assert!(Document::open(&p).is_err(), "{bad_href}");
    }

    // 5. XML entity declaration (XXE) & unsafe SYSTEM DOCTYPE in chapter XHTML
    for bad_ch in [
        r#"<?xml version="1.0"?><!DOCTYPE html [<!ENTITY x "boom">]><html><body><p>&x;</p></body></html>"#,
        r#"<?xml version="1.0"?><!DOCTYPE html SYSTEM "http://evil.invalid/x.dtd"><html><body><p>Hi</p></body></html>"#,
    ] {
        let p = dir.path().join("xxe.epub");
        fs::write(
            &p,
            build_zip(&[
                ("META-INF/container.xml", container, true),
                ("content.opf", opf, true),
                ("ch1.xhtml", bad_ch.as_bytes(), true),
            ]),
        )
        .unwrap();
        assert!(
            Document::open(&p)
                .unwrap_err()
                .to_string()
                .contains("Unsafe XML"),
            "{bad_ch}"
        );
    }

    // 6. Excessive XML depth bomb (> MAX_XML_DEPTH)
    let mut deep =
        String::from(r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body>"#);
    for _ in 0..=(MAX_XML_DEPTH + 5) {
        deep.push_str("<div>");
    }
    deep.push_str("<p>deep</p>");
    for _ in 0..=(MAX_XML_DEPTH + 5) {
        deep.push_str("</div>");
    }
    deep.push_str("</body></html>");
    let deep_path = dir.path().join("deep.epub");
    fs::write(
        &deep_path,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("content.opf", opf, true),
            ("ch1.xhtml", deep.as_bytes(), true),
        ]),
    )
    .unwrap();
    assert!(
        Document::open(&deep_path)
            .unwrap_err()
            .to_string()
            .contains("depth")
    );

    // 7. Decompression size bomb (> MAX_DOC_BYTES = 32 MiB)
    let big_doc = vec![b'A'; 33 * 1024 * 1024];
    let bomb = dir.path().join("bomb.epub");
    fs::write(
        &bomb,
        build_zip(&[
            ("META-INF/container.xml", container, true),
            ("content.opf", opf, true),
            ("ch1.xhtml", &big_doc, true),
        ]),
    )
    .unwrap();
    assert!(
        Document::open(&bomb)
            .unwrap_err()
            .to_string()
            .contains("limit")
    );

    // 8. Overwrite guards (never overwrite source; refuse overwriting existing destination unless overwrite=true)
    let valid_src = dir.path().join("valid.epub");
    fs::write(&valid_src, rich_epub3_fixture()).unwrap();
    let doc = Document::open(&valid_src).unwrap();

    let mut self_req = ExportRequest::new(vec![]);
    self_req.overwrite = true;
    assert!(
        doc.export(&valid_src, &self_req)
            .unwrap_err()
            .to_string()
            .contains("source EPUB")
    );

    let existing_dest = dir.path().join("existing.epub");
    fs::write(&existing_dest, b"keep-existing-file").unwrap();
    let no_overwrite = ExportRequest::new(vec![]);
    assert!(
        doc.export(&existing_dest, &no_overwrite)
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
    assert_eq!(fs::read(&existing_dest).unwrap(), b"keep-existing-file");
}

#[test]
fn illustration_chapter_omit_referenced_anchor_and_partial_translation_preserve_integrity() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("illus_anchor.epub");
    let out = dir.path().join("illus_anchor_vi.epub");

    let container = br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    let opf = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:22222222-3333-4444-5555-666666666666</dc:identifier>
    <dc:title>Anchor Test</dc:title>
    <dc:language>zh</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="img1" href="Images/art.png" media-type="image/png"/>
    <item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="c1"/>
    <itemref idref="c2"/>
  </spine>
</package>"##
        .as_bytes();

    let nav = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>TOC</title></head>
<body><nav epub:type="toc"><ol>
  <li><a href="Text/ch1.xhtml">插图页</a></li>
  <li><a href="Text/ch2.xhtml">第二章</a></li>
</ol></nav></body>
</html>"##
        .as_bytes();

    // Chapter 1: 1 broken-image notice + 1 valid image (omitting the single notice is allowed!).
    let ch1 = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>插图页</title></head>
<body>
  <p>[图片加载失败]</p>
  <img src="../Images/art.png" alt="Artwork"/>
</body>
</html>"##
        .as_bytes();

    // Chapter 2: referenced anchor inside omitted block + <br/> omit-first-keep-second.
    let ch2 = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>第二章</title></head>
<body>
  <p><a href="#keep-me">Jump</a></p>
  <p id="keep-me"><em>广告行</em></p>
  <p>广告前导<br/>真正正文。</p>
</body>
</html>"##
        .as_bytes();

    let png = minimal_png();
    fs::write(
        &src,
        build_zip(&[
            ("mimetype", b"application/epub+zip", false),
            ("META-INF/container.xml", container, true),
            ("OEBPS/package.opf", opf, true),
            ("OEBPS/nav.xhtml", nav, true),
            ("OEBPS/Images/art.png", &png, false),
            ("OEBPS/Text/ch1.xhtml", ch1, true),
            ("OEBPS/Text/ch2.xhtml", ch2, true),
        ]),
    )
    .unwrap();

    let doc = Document::open(&src).unwrap();
    let c1 = &doc.chapters()[0];
    let c2 = &doc.chapters()[1];

    // Omitting the lone broken-image notice on an illustration chapter succeeds.
    let c1_tr = ChapterTranslation::new(
        0,
        vec![UnitTranslation::omit(
            [&c1.units[0].id],
            "Thông báo ảnh lỗi",
        )],
    )
    .with_title("Trang minh họa");
    let c2_tr = ChapterTranslation::new(
        1,
        vec![
            UnitTranslation::translate(&c2.units[0].id, "Đi tới"),
            UnitTranslation::omit([&c2.units[1].id], "Dòng quảng cáo có anchor được trỏ tới"),
            UnitTranslation::omit([&c2.units[2].id], "Quảng cáo trước thẻ br"),
            UnitTranslation::translate(&c2.units[3].id, "Nội dung chính."),
        ],
    )
    .with_title("Chương 2");

    let mut req = ExportRequest::new(vec![c1_tr, c2_tr]);
    req.target_language = Some("vi_VN".into());
    req.mode = ExportMode::PreserveOnly;
    let report = doc.export(&out, &req).unwrap();
    assert_eq!(report.strategy, ExportStrategy::PreservedInPlace);
    assert_eq!(report.preserved_images, 1);

    let mut zip = BudgetedZipReader::open(&out, 64 * 1024 * 1024, 64 * 1024 * 1024).unwrap();
    let out_c1 = String::from_utf8(zip.read("OEBPS/Text/ch1.xhtml", 65536).unwrap()).unwrap();
    assert!(!out_c1.contains("[图片加载失败]"));
    assert!(out_c1.contains(r#"<img src="../Images/art.png" alt="Artwork"/>"#));

    let out_c2 = String::from_utf8(zip.read("OEBPS/Text/ch2.xhtml", 65536).unwrap()).unwrap();
    assert!(
        out_c2.contains(r#"<p id="keep-me"></p>"#),
        "referenced anchor lost: {out_c2}"
    );
    assert!(
        out_c2.contains("<p>Nội dung chính.</p>"),
        "leading br not cleaned: {out_c2}"
    );
}

#[test]
fn rebuild_standard_remaps_cross_chapter_links_footnotes_and_image_positions() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("rebuild_rich.epub");
    let out = dir.path().join("rebuild_rich_vi.epub");
    fs::write(&src, rich_epub3_fixture()).unwrap();

    let doc = Document::open(&src).unwrap();
    let u = &doc.chapters()[1].units;
    let ch1_tr = ChapterTranslation::new(
        1,
        vec![
            UnitTranslation::merge(
                [&u[0].id, &u[1].id],
                "Chương 128. Đột phá",
                Some("Gộp tiêu đề lặp".into()),
            ),
            UnitTranslation::omit([&u[2].id], "Bỏ báo lỗi ảnh"),
            UnitTranslation::translate(&u[3].id, "Tiêu Viêm mở mắt."),
            UnitTranslation::omit([&u[4].id], "Bỏ báo lỗi ảnh 2"),
            UnitTranslation::translate(&u[5].id, "Anh nhìn bản đồ."),
            UnitTranslation::translate(&u[6].id, "Gió biển thổi qua."),
            UnitTranslation::translate(&u[7].id, "Xem tiếp"),
            UnitTranslation::translate(&u[8].id, "chương kế"),
            UnitTranslation::translate(&u[9].id, "."),
            UnitTranslation::omit([&u[10].id], "Bỏ quảng cáo"),
            UnitTranslation::translate(&u[11].id, "Chú thích đấu khí."),
        ],
    );

    let mut req = ExportRequest::new(vec![ch1_tr]);
    req.target_language = Some("vi".into());
    req.title = Some("Bản Dựng Chuẩn".into());
    req.mode = ExportMode::RebuildStandard;

    let report = doc.export(&out, &req).unwrap();
    assert_eq!(report.strategy, ExportStrategy::RebuiltStandard);
    assert_eq!(report.preserved_images, 3);

    let reopened = Document::open(&out).unwrap();
    assert!(!reopened.needs_rebuild());
    assert_eq!(reopened.metadata().title.as_deref(), Some("Bản Dựng Chuẩn"));
    assert!(reopened.metadata().cover_href.is_some());

    let mut zip = BudgetedZipReader::open(&out, 64 * 1024 * 1024, 64 * 1024 * 1024).unwrap();
    let rebuilt_ch1 =
        String::from_utf8(zip.read(&reopened.chapters()[1].href, 65536).unwrap()).unwrap();
    // Image 1 stays between heading and "Tiêu Viêm mở mắt.", Image 2 stays between "Tiêu Viêm mở mắt." and "Anh nhìn bản đồ.".
    let pos_h1 = rebuilt_ch1.find("Chương 128. Đột phá").unwrap();
    let pos_img1 = rebuilt_ch1.find("Scene 1").unwrap();
    let pos_p1 = rebuilt_ch1.find("Tiêu Viêm mở mắt.").unwrap();
    let pos_img2 = rebuilt_ch1.find("Scene 2").unwrap();
    let pos_p2 = rebuilt_ch1.find("Anh nhìn bản đồ.").unwrap();
    assert!(pos_h1 < pos_img1 && pos_img1 < pos_p1 && pos_p1 < pos_img2 && pos_img2 < pos_p2);

    // Cross-chapter link remapped from ch129.xhtml#sec2 -> chapter_0003.xhtml#sec2!
    assert!(
        rebuilt_ch1.contains(r##"href="chapter_0003.xhtml#sec2""##),
        "remapped link missing: {rebuilt_ch1}"
    );
    // Inline noteref and footnote aside preserved in rebuilt chapter!
    assert!(rebuilt_ch1.contains(r##"epub:type="noteref""##));
    assert!(rebuilt_ch1.contains(r#"<aside epub:type="footnote" id="fn1">"#));
    assert!(rebuilt_ch1.contains("Chú thích đấu khí."));
}
