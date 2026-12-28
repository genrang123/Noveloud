//! Only touch data scoped to the managed project selected in the confirmation dialog.
use super::*;
use crate::analysis::direct::{Edition, TranslationPlan};
use rusqlite::{Connection, OpenFlags, params};
use std::collections::BTreeSet;

fn database(root: &Path, name: &str) -> Result<Option<Connection>> {
    let path = root.join(name);
    if !path.try_exists()? {
        return Ok(None);
    }
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && !meta.is_symlink(), "Unsafe project index");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Linked project index");
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON")?;
    Ok(Some(db))
}

pub(super) fn update(
    root: &Path,
    book: &Book,
    jobs: &[queue::JobRecord],
    change: Option<(&str, &str)>,
) -> Result<()> {
    let project = book.project_root()?;
    let library = project.parent().context("Missing library")?;
    let _lease = voices::lease(root, true)?;
    book.validate_active()?;
    let mut editions = database(root, "editions.sqlite3")?;
    let mut reading = database(root, "reading.sqlite3")?;
    let mut cast_files = Vec::new();
    if change.is_none() {
        let dir = root.join("casting");
        if dir.try_exists()? {
            ensure!(
                dir.canonicalize()?.parent() == Some(root.canonicalize()?.as_path()),
                "Linked cast folder"
            );
            for i in 0..book.languages.len() {
                for engine in reader_speech::SUPPORTED_ENGINES
                    .iter()
                    .copied()
                    .chain(std::iter::once(jobs::LEGACY_OMNI))
                {
                    let file = dir.join(local::cast_name(book, i, engine)?);
                    if file.try_exists()? {
                        ensure!(file.symlink_metadata()?.is_file(), "Invalid cast file");
                        let _ = local::load_cast(root, book, i, engine)?;
                        cast_files.push(file);
                    }
                }
            }
        }
    }
    let origin = project.join("source/original.epub");
    let mut edits = None;
    if origin.is_file()
        && let Some(db) = editions.as_mut()
        && db.table_exists(None, "editions")?
    {
        let source = origin.canonicalize()?;
        let hash = analysis::fingerprint(&source)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let entries = tx
            .prepare("SELECT id,body FROM editions WHERE id LIKE ?")?
            .query_map([format!("{hash}-%")], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, body) in entries {
            let mut edition: Edition = serde_json::from_slice(&body)?;
            if edition.source.canonicalize().ok().as_ref() != Some(&source) || edition.key() != id {
                continue;
            }
            if let Some((title, author)) = change {
                edition.title = title.trim().to_string();
                edition.author = (!author.trim().is_empty()).then(|| author.trim().to_string());
                tx.execute(
                    "UPDATE editions SET body=? WHERE id=?",
                    params![serde_json::to_vec(&edition)?, id],
                )?;
            } else {
                tx.execute("DELETE FROM editions WHERE id=?", [id])?;
            }
        }
        if change.is_none() && tx.table_exists(None, "edition_checkpoints")? {
            let keys: BTreeSet<_> = jobs
                .iter()
                .filter_map(|j| serde_json::from_str::<TranslationPlan>(&j.payload_json).ok())
                .filter(|p| p.source_hash == hash && p.project == project)
                .map(|p| p.checkpoint_key())
                .collect();
            for key in keys {
                tx.execute("DELETE FROM edition_checkpoints WHERE run_key=?", [key])?;
            }
        }
        edits = Some(tx);
    }
    let mut places = None;
    if let Some((title, author)) = change {
        reader_storage::projects::rename(library, project, title, author)?;
    } else {
        if let Some(db) = reading.as_mut()
            && db.table_exists(None, "reading")?
        {
            let tx = db.transaction()?;
            tx.execute("DELETE FROM reading WHERE book=?", [book.cache_id(0)])?;
            places = Some(tx);
        }
        reader_storage::projects::remove(library, project)?;
    }
    if let Some(tx) = edits {
        tx.commit()?;
    }
    if let Some(tx) = places {
        tx.commit()?;
    }
    for file in cast_files {
        fs::remove_file(file)?;
    }
    Ok(())
}
