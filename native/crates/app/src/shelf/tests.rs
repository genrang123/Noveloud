use super::*;
use std::fs;

fn imported(root: &Path) -> Result<Book> {
    let source = root.join("Light.txt");
    fs::write(&source, "Light over the water.")?;
    crate::local::import(root, &source, "en", "en", &Default::default())?;
    load_book(root)
}

fn load_book(root: &Path) -> Result<Book> {
    reader_storage::library(&root.join("Books"))?
        .books
        .pop()
        .context("Missing import")
}

#[test]
fn plain_import_checks_every_chapter_and_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    let path = book.project_root()?.join("project.db");
    Connection::open(&path)?.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES('Skip','',0),('Last','Ánh trăng',1)",
    )?;
    let book = load_book(root)?;
    assert_eq!(book.languages, ["original"]);
    assert_eq!(book.chapters.len(), 2);
    assert!(book.plain_unrecorded_original(|| false)?);
    let checks = std::cell::Cell::new(0);
    assert!(!book.plain_unrecorded_original(|| {
        checks.set(checks.get() + 1);
        checks.get() == 3
    })?);
    let cancel = AtomicBool::new(false);
    assert_eq!(
        measure(&book, "original", root, &cancel)?,
        (0, 0, Duration::ZERO)
    );
    assert!(measure(&book, "vi", root, &cancel).is_err());
    cancel.store(true, Ordering::Release);
    assert!(measure(&book, "original", root, &cancel).is_err());
    cancel.store(false, Ordering::Release);
    for sql in [
        "UPDATE chapters SET text=CAST(x'FF' AS TEXT) WHERE title='Last'",
        "UPDATE chapters SET text='Valid',included=0 WHERE title='Last'",
        "UPDATE chapters SET included=1 WHERE title='Last'; DROP TABLE translations",
    ] {
        Connection::open(&path)?.execute_batch(sql)?;
        assert!(measure(&book, "original", root, &cancel).is_err(), "{sql}");
    }
    Ok(())
}

#[test]
fn original_preserves_snapshot_pause_and_span_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    let project = book.project_root()?;
    let cancel = AtomicBool::new(false);
    for suffix in ["-wal", "-journal"] {
        let sidecar = project.join(format!("project.db{suffix}"));
        fs::write(&sidecar, b"pending")?;
        assert!(measure(&book, "original", root, &cancel).is_err());
        fs::remove_file(sidecar)?;
    }
    for sql in [
        "INSERT INTO reading_pauses VALUES(1,'original',0,-1,'longer')",
        "DELETE FROM reading_pauses; INSERT INTO spans(chapter,start,end,role) VALUES(1,0,99,'narrator')",
    ] {
        Connection::open(project.join("project.db"))?.execute_batch(sql)?;
        assert!(measure(&book, "original", root, &cancel).is_err(), "{sql}");
    }
    Ok(())
}

#[test]
fn translated_and_stale_rows_use_the_full_scan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    let path = book.project_root()?.join("project.db");
    Connection::open(&path)?.execute_batch(
        "INSERT INTO spans(chapter,start,end,role) SELECT id,0,length(text),'narrator' FROM chapters;
         INSERT INTO translations(span,language,generated) VALUES(1,'vi','Ánh sáng.')",
    )?;
    let book = load_book(root)?;
    let cancel = AtomicBool::new(false);
    assert!(!book.plain_unrecorded_original(|| false)?);
    assert_eq!(measure(&book, "vi", root, &cancel)?.0, 1);
    assert_eq!(measure(&book, "original", root, &cancel)?.0, 0);
    Connection::open(&path)?.execute_batch("UPDATE translations SET stale=1")?;
    assert_eq!(measure(&book, "vi", root, &cancel)?.0, 0);
    Ok(())
}

#[test]
fn original_verifies_project_audio_and_prefers_verified_local_audio() -> Result<()> {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    let path = book.project_root()?.join("project.db");
    let cancel = AtomicBool::new(false);
    Connection::open(&path)?.execute_batch("INSERT INTO audio VALUES(1,'original','old',0)")?;
    assert!(measure(&book, "original", root, &cancel).is_err());
    let rows = book.read_parts(1, "original")?.0;
    let key = renders::key(&book.cache_id(1), "original", &rows);
    let folder = root.join("recordings");
    fs::create_dir(&folder)?;
    let sha = format!("{:x}", Sha256::digest(b"recording"));
    let file = folder.join(format!("{sha}.mp3"));
    fs::write(&file, b"recording")?;
    let db = Connection::open(folder.join("index.sqlite3"))?;
    db.execute_batch("CREATE TABLE tracks(id,sha,rate,frames,peaks,cues)")?;
    db.execute(
        "INSERT INTO tracks VALUES(?,?,8000,16000,x'00','[]')",
        [key, sha],
    )?;
    drop(db);
    let expected = (0, 1, Duration::from_secs(2));
    assert_eq!(measure(&book, "original", root, &cancel)?, expected);
    Connection::open(&path)?.execute_batch("DELETE FROM audio")?;
    assert_eq!(measure(&book, "original", root, &cancel)?, expected);
    fs::write(file, b"tampered")?;
    assert!(measure(&book, "original", root, &cancel).is_err());
    Ok(())
}

#[test]
#[ignore = "Release measurement for plain original imports"]
fn measure_large_original_imports() -> Result<()> {
    for count in [500, 5000] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let book = imported(root)?;
        let db = Connection::open(book.project_root()?.join("project.db"))?;
        db.execute(
            "UPDATE chapters SET text=?",
            [
                "The small boat drifted slowly towards the harbor before the storm arrived. "
                    .repeat(80),
            ],
        )?;
        db.execute(
            "WITH RECURSIVE ids(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM ids WHERE n<?)
             INSERT INTO chapters(title,text,included) SELECT n,text,1 FROM ids,chapters WHERE id=1",
            [count as i64],
        )?;
        drop(db);
        let book = load_book(root)?;
        assert_eq!(book.chapters.len(), count);
        let cancel = AtomicBool::new(false);
        let scan = || measure(&book, "original", root, &cancel);
        let expected = (0, 0, Duration::ZERO);
        assert_eq!(scan()?, expected);
        let mut samples = [Duration::ZERO; 5];
        for sample in &mut samples {
            let start = Instant::now();
            assert_eq!(scan()?, expected);
            *sample = start.elapsed();
        }
        samples.sort();
        eprintln!("{count} chapters × 6000 bytes, median {:?}", samples[2]);
    }
    Ok(())
}
