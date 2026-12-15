mod migration;

use crate::{
    SchemaUpgrade,
    tree::{self, Kind, SQLITE_SIDECARS, Tree},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};
use url::Url;

const PRAGMAS: &str = "PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;";

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(super) fn snapshot(input: &Path, output: &Path, staging: &Path) -> Result<()> {
    let input_file = tree::open_file(input, false)?;
    let mut sidecars = Vec::new();
    for suffix in SQLITE_SIDECARS {
        let path = with_suffix(input, suffix);
        match fs::symlink_metadata(&path) {
            Ok(_) => sidecars.push((suffix, tree::open_file(&path, false)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    // Recover any committed WAL/hot journal on disposable files. SQLite never
    // opens the original files and regenerates its shared-memory index if needed.
    let scratch = tempfile::tempdir_in(staging)?;
    let scratch_db = scratch.path().join("snapshot.db");
    tree::copy_file(&input_file, &scratch_db, None)?;
    for (suffix, file) in &sidecars {
        if *suffix != "-shm" {
            tree::copy_file(file, &with_suffix(&scratch_db, suffix), None)?;
        }
    }
    let source = Connection::open_with_flags(scratch_db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    source.execute_batch(PRAGMAS)?;
    File::create_new(output)?;
    let mut destination = Connection::open_with_flags(output, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    destination.execute_batch(PRAGMAS)?;
    destination.execute_batch("PRAGMA synchronous=FULL;")?;
    ensure!(
        matches!(
            Backup::new(&source, &mut destination)?.step(-1)?,
            StepResult::Done
        ),
        "Incomplete SQLite backup"
    );
    let mode: String = destination.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(mode == "delete", "Backup still needs SQLite sidecars");
    destination.close().map_err(|(_, error)| error)?;
    sync(output)?;
    Ok(())
}

fn sync(path: &Path) -> Result<()> {
    File::options().write(true).open(path)?.sync_all()?;
    Ok(())
}

fn check(db: &Connection) -> Result<()> {
    let result: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(result == "ok", "SQLite integrity check failed: {result}");
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "SQLite foreign key check failed"
    );
    Ok(())
}

fn read<T>(path: &Path, query: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let _guard = tree::open_file(path, false)?;
    // This is for verified standalone copies. Reading them creates no -shm file
    // and changes no bytes even if the bundle is on read-only media.
    let mut uri =
        Url::from_file_path(path).map_err(|()| anyhow::anyhow!("Invalid SQLite file path"))?;
    uri.set_query(Some("immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch(PRAGMAS)?;
    query(&db)
}

pub(super) fn validate_library(root: &Path, inventory: &Tree) -> Result<()> {
    for (path, kind) in &inventory.0 {
        // A database-only pass misses a version directory whose catalog was lost.
        if path
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case(".project-runs"))
        {
            ensure!(
                *kind == Kind::Directory
                    && inventory.0.get(&path.join("catalog.sqlite3")) == Some(&Kind::Database),
                "Missing project catalog in {}",
                path.display()
            );
        }
        if *kind != Kind::Database {
            continue;
        }
        read(&root.join(path), |db| {
            check(db)?;
            if path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("catalog.sqlite3"))
            {
                let catalog_folder = path.parent().context("Catalog must be in .project-runs")?;
                // Per-operation snapshots contain one database and its historical
                // catalog. Only live catalogs require every referenced run in place.
                if catalog_folder
                    .parent()
                    .is_some_and(|p| p.ends_with(".native-version-backups"))
                    && catalog_folder
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| s.starts_with("run-"))
                {
                    ensure!(
                        inventory.0.get(&catalog_folder.join("project.db"))
                            == Some(&Kind::Database),
                        "Incomplete version snapshot"
                    );
                    return Ok(());
                }
                ensure!(
                    catalog_folder.ends_with(".project-runs"),
                    "Catalog must be in .project-runs"
                );
                let project = catalog_folder
                    .parent()
                    .context("Catalog has no project root")?;
                ensure!(
                    inventory.0.get(&project.join("project.db")) == Some(&Kind::Database),
                    "Catalog has no base project database"
                );
                let mut stmt =
                    db.prepare("SELECT number, active, main FROM runs ORDER BY number")?;
                let mut rows = stmt.query([])?;
                let (mut previous, mut active, mut main) = (0, 0, 0);
                while let Some(row) = rows.next()? {
                    let (number, is_active, is_main): (i64, i64, i64) =
                        (row.get(0)?, row.get(1)?, row.get(2)?);
                    ensure!(
                        number > previous && matches!(is_active, 0 | 1) && matches!(is_main, 0 | 1),
                        "Invalid project run {number}"
                    );
                    previous = number;
                    active += is_active;
                    main += is_main;
                    let run = if number == 1 {
                        project.to_path_buf()
                    } else {
                        catalog_folder.join(format!("run-{number:06}"))
                    };
                    ensure!(
                        inventory.0.get(&run.join("project.db")) == Some(&Kind::Database),
                        "Missing database for project run {number}"
                    );
                }
                ensure!(
                    active == 1 && main == 1,
                    "Invalid active/main project run selection"
                );
            }
            Ok(())
        })
        .with_context(|| format!("Validating {}", path.display()))?;
    }
    Ok(())
}

pub(super) fn upgrade_library(root: &Path, inventory: &Tree) -> Result<Vec<SchemaUpgrade>> {
    let mut changed = Vec::new();
    for (path, kind) in &inventory.0 {
        if *kind != Kind::Database
            || super::embedded_backup(path)
            || !path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("project.db"))
        {
            continue;
        }
        if let Some(from) = upgrade_project(&root.join(path))
            .with_context(|| format!("Upgrading {}", path.display()))?
        {
            changed.push(SchemaUpgrade {
                path: path.clone(),
                from,
                to: 12,
            });
        }
    }
    Ok(changed)
}

fn upgrade_project(path: &Path) -> Result<Option<i64>> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch(PRAGMAS)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 12 {
        return Ok(None);
    }
    ensure!(
        (8..=11).contains(&version),
        "Unsupported project schema v{version}"
    );
    let tx = db.transaction()?;
    migration::apply(&tx, version)?;
    check(&tx)?;
    tx.commit()?;
    db.close().map_err(|(_, error)| error)?;
    sync(path)?;
    Ok(Some(version))
}
