use super::*;
use std::fs;

#[test]
fn shelf_reader_recovers_from_prepare_and_step_errors_and_rebinds() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let book = imported(dir.path())?;
    let mut other = book.clone();
    other.run += 1;
    let shelf = Shelf::open(dir.path())?;
    let path = shelf.db.as_ref().unwrap();
    let writer = Connection::open(path)?;
    writer.execute(
        "INSERT INTO reading VALUES(?,?,?,-1,'track',0.25,1)",
        params![book.cache_id(0), book.chapters[0].id, book.languages[0]],
    )?;
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::ZERO)?;
    let mut read = Shelf::reader(&db);
    // Fail first during preparation, then while stepping the prepared statement.
    for _ in 0..2 {
        writer.execute_batch("BEGIN EXCLUSIVE")?;
        assert!(read(&book).is_none());
        writer.execute_batch("COMMIT")?;
        assert_eq!(read(&book).unwrap().milliseconds, 0);
    }
    assert!(read(&other).is_none());
    writer.execute_batch("UPDATE reading SET milliseconds='invalid'")?;
    assert!(read(&book).is_none());
    writer.execute_batch("UPDATE reading SET milliseconds=42")?;
    assert_eq!(read(&book).unwrap().milliseconds, 42);
    Ok(())
}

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

fn covers(cache: &CoverCache, books: &[Arc<Book>]) -> Vec<Arc<image::RgbImage>> {
    let mut out = Vec::new();
    let order = (0..books.len()).collect::<Vec<_>>();
    cache.scan(books, &order, &AtomicBool::new(false), |_, p| out.push(p));
    out
}

fn write_padded_cover(path: &Path, red: u8) -> Result<()> {
    let png = image::RgbaImage::from_pixel(8, 12, image::Rgba([red, 20, 30, 128]));
    png.save(path)?;
    fs::File::options().write(true).open(path)?.set_len(512)?;
    Ok(())
}

#[test]
fn project_thumbnail_rechecks_guarded_bytes_and_leaves_the_cache_unchanged() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let books = [Arc::new(imported(dir.path())?)];
    let path = books[0].project_root()?.join("source/cover.png");
    let shelf = Shelf::default();
    let project = || shelf.project_thumbnail(&books[0]);
    write_padded_cover(&path, 40)?;
    let first = project().unwrap();
    assert_eq!(Some(&*first), thumbnail(&books[0]).as_ref());
    assert!(shelf.covers.entries.lock().unwrap().is_empty());
    let cached = covers(&shelf.covers, &books);
    assert!(Arc::ptr_eq(&cached[0], &project().unwrap()));

    write_padded_cover(&path, 200)?;
    let changed = project().unwrap();
    assert_ne!(first, changed);
    assert_eq!(Some(&*changed), thumbnail(&books[0]).as_ref());
    assert_eq!(shelf.covers.entries.lock().unwrap().len(), 1);
    write_padded_cover(&path, 40)?;
    assert!(Arc::ptr_eq(&cached[0], &project().unwrap()));

    // A malformed higher-priority JPEG must not fall through to the cached PNG.
    let jpg = path.with_extension("jpg");
    fs::write(&jpg, b"broken")?;
    assert!(project().is_none());
    fs::remove_file(jpg)?;
    #[cfg(windows)]
    {
        let _writer = fs::File::options().write(true).open(&path)?;
        assert!(project().is_none());
    }
    fs::remove_file(path)?;
    assert!(project().is_none());
    Ok(())
}

#[test]
fn shelf_covers_recheck_guarded_bytes_and_decode_limits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let books = [Arc::new(imported(dir.path())?)];
    let path = books[0].project_root()?.join("source/cover.png");
    let cache = CoverCache::default();
    let scan = || covers(&cache, &books);
    assert!(scan().is_empty());
    let write = |red| write_padded_cover(&path, red);
    write(40)?;
    let first = scan();
    assert_eq!(Some(&*first[0]), thumbnail(&books[0]).as_ref());
    assert!(Arc::ptr_eq(&first[0], &scan()[0]));
    write(200)?;
    let changed = scan();
    assert_ne!(first, changed);
    assert_eq!(Some(&*changed[0]), thumbnail(&books[0]).as_ref());
    #[cfg(windows)]
    {
        let _writer = fs::File::options().write(true).open(&path)?;
        assert!(scan().is_empty());
    }
    assert_eq!(scan(), changed);
    fs::write(&path, b"broken")?;
    assert!(scan().is_empty());
    image::RgbImage::new(6001, 1).save(&path)?;
    assert!(scan().is_empty());
    write(40)?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_len(16 * 1024 * 1024 + 1)?;
    assert!(scan().is_empty());
    write(200)?;
    assert_eq!(scan(), changed);
    fs::remove_file(path)?;
    assert!(scan().is_empty());
    Ok(())
}

#[test]
fn shelf_covers_reuse_the_prefix_across_long_and_cancelled_scans() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let book = imported(dir.path())?;
    let db = book.project_root()?.join("project.db");
    let library = dir.path().join("second");
    for i in 0..COVER_LIMIT + 2 {
        let project = library.join(format!("book-{i}"));
        fs::create_dir_all(project.join("source"))?;
        fs::copy(&db, project.join("project.db"))?;
        image::RgbImage::from_pixel(8, 12, image::Rgb([i as u8, 0, 0]))
            .save(project.join("source/cover.png"))?;
    }
    let books: Vec<_> = reader_storage::library(&library)?
        .books
        .into_iter()
        .map(Arc::new)
        .collect();
    let mut shelf = Shelf::default();
    let cache = shelf.covers.clone();
    let first = covers(&cache, &books);
    assert_eq!(first.len(), COVER_LIMIT + 2);
    for _ in 0..3 {
        shelf.cancel = Arc::default();
        let cancel = shelf.cancel.clone();
        cache.scan(&books, &[1, 0], &cancel, |i, p| {
            assert_eq!(i, 1);
            assert!(Arc::ptr_eq(&first[1], &p));
            let project = shelf.project_thumbnail(&books[0]).unwrap();
            assert!(Arc::ptr_eq(&project, &first[0]));
            assert!(Arc::ptr_eq(&cache.entries.lock().unwrap()[0].pixels, &p));
            shelf.invalidate();
        });
        assert!(cancel.load(Ordering::Acquire));
        let next = covers(&cache, &books);
        assert_eq!(next, first);
        assert_eq!(cache.entries.lock().unwrap().len(), COVER_LIMIT);
        for i in 0..COVER_LIMIT {
            assert!(Arc::ptr_eq(&first[i], &next[i]));
        }
    }
    let other = [Arc::new(book)];
    image::RgbImage::from_pixel(8, 12, image::Rgb([0, 9, 9]))
        .save(other[0].project_root()?.join("source/cover.png"))?;
    let switched = covers(&cache, &other);
    assert_eq!(Some(&*switched[0]), thumbnail(&other[0]).as_ref());
    let duplicate = covers(&cache, &[other[0].clone(), other[0].clone()]);
    assert!(Arc::ptr_eq(&duplicate[0], &duplicate[1]));
    assert_eq!(cache.entries.lock().unwrap().len(), 1);
    assert!(Arc::ptr_eq(&switched[0], &covers(&cache, &other)[0]));
    Ok(())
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
fn indexed_scan_uses_current_edits_and_verifies_local_and_project_recordings() -> Result<()> {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    let project = book.project_root()?;
    let path = project.join("project.db");
    let audio = project.join("audio/vi");
    fs::create_dir_all(&audio)?;
    let mp3 = include_bytes!("../../../../test-support/the-letter.mp3");
    let file = audio.join("0003.mp3");
    fs::write(&file, mp3)?;
    let modified = file
        .metadata()?
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES('Two','No recording',1),
         ('Three','Project recording',1),('Four','Last',1);
         INSERT INTO spans(id,chapter,start,end,role,segment_type,emotion)
            SELECT id,id,0,length(text),'narrator','dialogue','happy' FROM chapters;
         INSERT INTO translations(span,language,generated,edited,stale)
            SELECT id,'vi','Bản dịch','Đã sửa',chapter=4 FROM spans;
         INSERT INTO reading_pauses VALUES(1,'vi',1,2,'longer');
         INSERT INTO audio VALUES(3,'vi','project',1)",
    )?;
    db.execute(
        "INSERT INTO chapter_audio_index VALUES(3,'vi','project',?,?,8000,16000,x'00',1)",
        params![
            i64::try_from(mp3.len())?,
            i64::try_from(modified.as_nanos())?
        ],
    )?;
    drop(db);
    let book = load_book(root)?;
    let rows = book.read_parts(1, "vi")?.0;
    let key = renders::key(&book.cache_id(1), "vi", &rows);
    let folder = root.join("recordings");
    fs::create_dir(&folder)?;
    let sha = format!("{:x}", Sha256::digest(mp3));
    fs::write(folder.join(format!("{sha}.mp3")), mp3)?;
    let index = folder.join("index.sqlite3");
    let db = Connection::open(&index)?;
    db.execute_batch("CREATE TABLE tracks(id TEXT PRIMARY KEY,sha,rate,frames,peaks,cues)")?;
    db.execute(
        "INSERT INTO tracks VALUES(?,?,8000,8000,x'01','[]')",
        [key, sha],
    )?;
    drop(db);
    let cancel = AtomicBool::new(false);
    let scan = || measure(&book, "vi", root, &cancel);
    assert_eq!(scan()?, (3, 2, Duration::from_secs(3)));
    let interrupted = book.read_batch(
        0,
        "vi",
        || cancel.load(Ordering::Acquire),
        |ch, _| {
            assert_eq!(ch.id, 1);
            cancel.store(true, Ordering::Release);
        },
    );
    assert!(interrupted.is_err());
    assert!(scan().is_err());
    cancel.store(false, Ordering::Release);
    #[cfg(windows)]
    {
        let _writer = fs::File::options().write(true).open(&path)?;
        assert!(scan().is_err());
    }
    Connection::open(&path)?.execute_batch("UPDATE translations SET edited='Khác' WHERE span=1")?;
    assert_eq!(scan()?, (3, 1, Duration::from_secs(2)));
    Connection::open(&path)?.execute_batch("UPDATE translations SET stale=1 WHERE span=2")?;
    assert_eq!(scan()?, (2, 1, Duration::from_secs(2)));
    fs::write(file, b"tampered")?;
    assert!(scan().is_err());
    Ok(())
}

#[test]
fn shelf_checks_the_active_run_for_changes_between_batches() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    let project = book.project_root()?;
    let runs = project.join(".project-runs");
    let second = runs.join("run-000002");
    fs::create_dir_all(&second)?;
    let db = Connection::open(runs.join("catalog.sqlite3"))?;
    db.execute_batch(include_str!("../../../importer/src/catalog.sql"))?;
    db.execute_batch(
        "UPDATE runs SET active=0; INSERT INTO runs(number,active,main) VALUES(2,1,0)",
    )?;
    drop(db);
    let file = second.join("project.db");
    fs::copy(project.join("project.db"), &file)?;
    let book = load_book(root)?;
    assert_eq!(book.run, 2);
    let mut revision = None;
    check_project_revision(&book, &mut revision)?;
    check_project_revision(&book, &mut revision)?;
    // Force a distinct timestamp even on filesystems with coarse resolution.
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(file.metadata()?.modified()? - Duration::from_secs(10))?;
    assert!(check_project_revision(&book, &mut revision).is_err());
    Ok(())
}

#[cfg(any(windows, unix))]
#[test]
fn shelf_detects_a_checkpointed_edit_with_restored_mtime() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let book = imported(dir.path())?;
    let path = book.project_root()?.join("project.db");
    Connection::open(&path)?
        .execute_batch("PRAGMA journal_mode=WAL; UPDATE chapters SET text='First' WHERE id=1")?;
    let before = path.metadata()?;
    #[cfg(windows)]
    let before_change = windows_change_time(&fs::File::open(&path)?);
    let mut initial = None;
    check_project_revision(&book, &mut initial)?;
    Connection::open(&path)?.execute_batch("UPDATE chapters SET text='Other' WHERE id=1")?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(before.modified()?)?;
    let after = path.metadata()?;
    assert_eq!(before.len(), after.len());
    assert_eq!(before.modified()?, after.modified()?);
    // A checkpoint and timestamp restoration can fit in a single filesystem
    // clock tick. Windows can also report no change time at all.
    #[cfg(windows)]
    let changed = before_change != windows_change_time(&fs::File::open(&path)?);
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
    };
    let result = check_project_revision(&book, &mut initial);
    if changed {
        assert_eq!(
            result.unwrap_err().to_string(),
            "Project changed during scan"
        );
    } else {
        result?;
    }
    Ok(())
}

#[cfg(any(windows, unix))]
#[test]
fn shelf_rejects_a_change_time_difference_alone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let book = imported(dir.path())?;
    let mut initial = None;
    check_project_revision(&book, &mut initial)?;
    let previous = initial.as_mut().unwrap();
    // Vary only the saved sample, independent of the host clock's resolution.
    #[cfg(windows)]
    {
        previous.changed = Some(previous.changed.unwrap_or_default() ^ 1);
    }
    #[cfg(unix)]
    {
        previous.changed.1 ^= 1;
    }
    let error = check_project_revision(&book, &mut initial).unwrap_err();
    assert_eq!(error.to_string(), "Project changed during scan");
    Ok(())
}

#[test]
fn inaccessible_recording_index_is_not_a_cache_miss() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let book = imported(root)?;
    Connection::open(book.project_root()?.join("project.db"))?.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES('Last','Another chapter',1)",
    )?;
    let book = load_book(root)?;
    let index = root.join("recordings/index.sqlite3");
    fs::create_dir_all(&index)?;
    let scan = || measure(&book, "original", root, &AtomicBool::new(false));
    assert!(scan().is_err());
    fs::remove_dir(&index)?;
    Connection::open(index)?.execute_batch("CREATE TABLE tracks(id TEXT PRIMARY KEY)")?;
    assert!(scan().is_err());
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
