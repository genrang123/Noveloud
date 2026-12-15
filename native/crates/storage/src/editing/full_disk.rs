use super::*;

// Force SQLITE_FULL through the real pager without filling a user's drive.
#[test]
#[ignore = "Requires the generated Lighthouse fixture"]
fn sqlite_full_rolls_back_wording_pause_and_audio_then_allows_a_new_save() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src =
        PathBuf::from(std::env::var_os("READER_DEMO").context("READER_DEMO")?).join("lighthouse");
    let root = dir.path().join("lighthouse");
    let out = root.join(".project-runs/run-000002");
    fs::create_dir_all(&out)?;
    for name in [
        "project.db",
        ".project-runs/catalog.sqlite3",
        ".project-runs/run-000002/project.db",
    ] {
        fs::copy(src.join(name), root.join(name))?;
    }
    File::create_new(root.join(".project.lock"))?;
    let path = out.join("project.db");
    let db = Connection::open(&path)?;
    db.execute_batch("INSERT INTO audio VALUES(4,'vi','old',1); INSERT INTO reading_pauses VALUES(4,'vi',3,1,'longer'); VACUUM;")?;
    drop(db);
    let demo = Demo::open(dir.path())?;
    let current = || -> Result<Sentence> {
        let book = crate::library(dir.path())?
            .books
            .into_iter()
            .find(|b| b.run == 2)
            .context("active book")?;
        book.read(4, "vi")?.rows[2]
            .edit
            .clone()
            .context("editable row")
    };
    let before = current()?;
    let lock = demo.lock()?;
    let failure = demo
        .write(&path, validate, |tx| {
            let pages: i64 = tx.query_row("PRAGMA page_count", [], |r| r.get(0))?;
            tx.pragma_update(None, "max_page_count", pages)?;
            demo.apply_sentence(tx, &before, Change::Save("雪".repeat(100_000)))
        })
        .unwrap_err();
    assert_eq!(
        failure
            .downcast_ref::<rusqlite::Error>()
            .and_then(|e| e.sqlite_error_code()),
        Some(rusqlite::ErrorCode::DiskFull)
    );
    drop(lock);
    let check = |database: &Path| -> Result<()> {
        let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_database(&db)?;
        assert!(db.prepare("SELECT 1 FROM reading_pauses WHERE chapter=4 AND version='vi' AND unit=3 AND level='longer'")?.exists([])?);
        assert!(
            db.prepare("SELECT 1 FROM audio WHERE chapter=4 AND version='vi' AND current=1")?
                .exists([])?
        );
        Ok(())
    };
    check(&path)?;
    let backup = fs::read_dir(root.join(".native-backups"))?
        .next()
        .context("missing backup")??
        .path();
    check(&backup)?;
    let after = current()?;
    assert_eq!(before.edited, after.edited);
    assert_eq!(before.generated, after.generated);
    demo.apply(
        &after,
        Change::Save("Bản sửa sau khi giải phóng dung lượng.".into()),
    )?;
    assert_eq!(
        current()?.edited.as_deref(),
        Some("Bản sửa sau khi giải phóng dung lượng.")
    );
    Ok(())
}
