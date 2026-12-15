use reader_importer::{import_book, parse_book};
use std::{fs, path::PathBuf};

const HEADER: usize = 96;
const TEXT: usize = HEADER + 248;
fn sample(data: &[u8], length: usize, compressed: bool) -> Vec<u8> {
    let mut file = vec![0; TEXT];
    file[60..68].copy_from_slice(b"BOOKMOBI");
    file[77] = 2;
    file[78..82].copy_from_slice(&(HEADER as u32).to_be_bytes());
    file[86..90].copy_from_slice(&(TEXT as u32).to_be_bytes());
    let h = &mut file[HEADER..];
    h[1] = if compressed { 2 } else { 1 };
    h[4..8].copy_from_slice(&(length as u32).to_be_bytes());
    h[9] = 1;
    h[10] = 16;
    h[16..20].copy_from_slice(b"MOBI");
    h[23] = 232;
    h[27] = 2;
    h[28..32].copy_from_slice(&65001u32.to_be_bytes());
    h[39] = 6;
    file.extend_from_slice(data);
    file
}

#[test]
fn mobi6_records_metadata_and_original() {
    let tmp = tempfile::tempdir().unwrap();
    let html = "<html><head><title>The sea</title></head><body><p><a filepos=150>Chapter I</a></p><h1>Chapter I</h1><p>Đèn biển</p><h1>Chapter II</h1><p>Tide</p></body></html>";
    let mut data = sample(html.as_bytes(), html.len(), false);
    data[HEADER + 243] = 3;
    data.extend_from_slice(&[0, 0x11, 0x82]);
    let path = tmp.path().join("Sea.mobi");
    fs::write(&path, &data).unwrap();
    let book = parse_book(&path).unwrap();
    assert_eq!(book.title.as_deref(), Some("The sea"));
    assert_eq!(book.chapters.len(), 3);
    assert!(book.chapters[0].text.contains("• Chapter I"));
    assert!(book.chapters[1].text.contains("Đèn biển"));
    let project = import_book(&path, &tmp.path().join("Books"), "en", "vi").unwrap();
    assert_eq!(
        fs::read(project.join("source/original.mobi")).unwrap(),
        data
    );
    let legacy = tmp.path().join("old.azw");
    // Literal run, overlapping back-reference, space + character and a CP1252 byte.
    let mut packed = sample(&[2, b'h', b'a', 0x80, 0x11, 0xf8, 1, 0x80], 9, true);
    packed[HEADER + 28..HEADER + 32].copy_from_slice(&1252u32.to_be_bytes());
    fs::write(&legacy, packed).unwrap();
    assert_eq!(parse_book(&legacy).unwrap().chapters[0].text, "hahaha x€");
}

#[test]
fn mobi6_rejects_encryption_corruption_and_other_formats() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("bad.mobi");
    let bad = |data: Vec<u8>| {
        fs::write(&file, data).unwrap();
        assert!(parse_book(&file).is_err());
    };
    for (offset, value) in [
        (60, 0),
        (77, 3),
        (78, 255),
        (86, 255),
        (HEADER + 13, 2),
        (HEADER + 1, 99),
        (HEADER + 39, 8),
        (HEADER + 168, 1),
        (HEADER + 175, 1),
        (HEADER + 243, 2),
        (HEADER + 4, 255),
        (HEADER + 88, 255),
    ] {
        let mut data = sample(b"book", 4, false);
        data[offset] = value;
        bad(data);
    }
    for raw in [&[8, 1][..], &[128], &[128, 0], &[128, 8], &[b'x', 128, 15]] {
        bad(sample(raw, 4, true));
    }
    for len in [0, 77, HEADER, TEXT, TEXT + 3] {
        bad(sample(b"book", 4, false)[..len].to_vec());
    }
}

#[test]
#[ignore = "Local Project Gutenberg pg11.mobi sample"]
fn gutenberg_mobi6() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/e2a-09/pg11.mobi");
    let book = parse_book(&file).unwrap();
    assert_eq!(
        book.title.as_deref(),
        Some("Alice's Adventures in Wonderland")
    );
    let chapters: Vec<_> = book
        .chapters
        .iter()
        .filter(|c| c.title.to_lowercase().starts_with("chapter "))
        .collect();
    println!(
        "MOBI sections: {:?}",
        book.chapters
            .iter()
            .map(|c| (&c.title, c.text.len()))
            .collect::<Vec<_>>()
    );
    assert_eq!(chapters.len(), 12);
    assert!(chapters.iter().all(|c| c.text.len() > 5000));
    assert!(chapters[0].text.contains("Alice was beginning"));
    assert!(chapters[11].text.contains("child-life"));
}
