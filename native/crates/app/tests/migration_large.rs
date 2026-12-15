//! A reproducible volume with a long chapter, mixed scripts and manual dialogue.
use anyhow::{Result, bail};
use reader_recovery::{Adoption, verify_backup};
use reader_storage::library;
use rusqlite::{Connection, params};
use std::fs;

#[test]
fn large_migration_requires_the_reviewed_files_and_survives_a_cancel() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("WebApp");
    let ws = temp.path().join("Native");
    let root = source.join("Hải đăng 日本");
    fs::create_dir_all(&root)?;
    let file = root.join("project.db");
    let mut db = Connection::open(&file)?;
    db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
    let tx = db.transaction()?;
    tx.execute_batch("INSERT INTO settings VALUES('novel_id','novel_synthetic'),('source_language','en'),('target_language','vi'); INSERT INTO volumes(id,title) VALUES(1,'Volume 1'); INSERT INTO studio_job VALUES(1,'past','{}','translate','uncertain','2026-01-01'); INSERT INTO consent VALUES('https://provider.invalid');")?;
    let unit = "Harbour lights at midnight. 🌊 日本 ";
    let width = unit.chars().count() as i64;
    let count = 10_000i64;
    assert!(width * count >= 320_000);
    tx.execute(
        "INSERT INTO chapters(id,title,text,included) VALUES(1,'Night',?,1)",
        [unit.repeat(count as usize)],
    )?;
    {
        let mut passage=tx.prepare("INSERT INTO spans(id,chapter,start,end,role,segment_type,speaker_id) VALUES(?,1,?,?,'narrator','narration','SYS_NARRATOR')")?;
        let mut translation = tx.prepare("INSERT INTO translations VALUES(?,'vi',?,?,0)")?;
        for n in 1..=count {
            passage.execute(params![n, (n - 1) * width, n * width])?;
            translation.execute(params![
                n,
                format!("Ánh đèn {n}."),
                (n % 100 == 0).then(|| format!("Sửa tay {n} 🌊"))
            ])?;
        }
    }
    tx.commit()?;
    drop(db);
    let original = fs::read(&file)?;
    let prepare = || Adoption::inspect(&source, &ws);
    fs::write(source.join("old.txt"), b"abc")?;
    let plan = prepare()?;
    fs::rename(source.join("old.txt"), source.join("new.txt"))?;
    assert!(plan.publish(|_| Ok(()), |_| Ok(())).is_err());
    let cancelled = prepare()?.publish(
        |_| Ok(()),
        |step| {
            if step == "publish" {
                bail!("cancelled at publication");
            }
            Ok(())
        },
    );
    assert!(
        cancelled
            .unwrap_err()
            .to_string()
            .contains("cancelled at publication")
    );
    assert_eq!(fs::read_dir(ws.join("Migrations"))?.count(), 0);
    let copy = prepare()?.publish(|_| Ok(()), |_| Ok(()))?;
    let books = library(&copy)?;
    assert!(books.unavailable.is_empty() && books.books.len() == 1);
    let book = &books.books[0];
    assert!(book.native_id(&ws).is_some());
    let rows = book.read(1, "vi")?.rows;
    assert_eq!(rows.len(), count as usize);
    for (i, row) in rows.iter().enumerate() {
        let n = i + 1;
        assert_eq!(row.id, Some(n as i64));
        assert_eq!(row.source, unit);
        assert_eq!(row.edited, n % 100 == 0);
        let expected = if row.edited {
            format!("Sửa tay {n} 🌊")
        } else {
            format!("Ánh đèn {n}.")
        };
        assert_eq!(row.translation.as_deref(), Some(expected.as_str()));
    }
    let db = Connection::open(book.project_root()?.join("project.db"))?;
    assert!(
        db.prepare("SELECT 1 FROM studio_job WHERE state='uncertain'")?
            .exists([])?
    );
    assert!(!db.prepare("SELECT 1 FROM consent")?.exists([])?);
    verify_backup(&copy.parent().unwrap().join("Backup"))?;
    assert!(fs::read(file)? == original);
    Ok(())
}
