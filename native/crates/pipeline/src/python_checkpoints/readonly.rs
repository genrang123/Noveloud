use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use super::{BlockReason, PythonCheckpointError, Result, UnsupportedOperation};

#[derive(Debug, Clone)]
pub(crate) struct RunSelection {
    pub active_run: i64,
    pub main_run: i64,
    pub db_path: PathBuf,
}

pub(crate) fn check_no_symlink(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    if meta.is_symlink() {
        return Err(PythonCheckpointError::UnsafePath(format!(
            "symbolic link is not allowed: {}",
            path.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(PythonCheckpointError::UnsafePath(format!(
                "reparse point is not allowed: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn check_regular_file(path: &Path) -> Result<File> {
    check_no_symlink(path)?;
    let meta = fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            PythonCheckpointError::InvalidInput(format!("missing file: {}", path.display()))
        } else {
            PythonCheckpointError::Io(err)
        }
    })?;
    if !meta.is_file() {
        return Err(PythonCheckpointError::UnsafePath(format!(
            "expected a regular file: {}",
            path.display()
        )));
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ prevents concurrent writers from mutating the DB while we inspect it.
        opts.share_mode(1);
    }
    Ok(opts.open(path)?)
}

fn check_sidecars_clean(db_path: &Path) -> Result<()> {
    for suffix in ["-wal", "-journal"] {
        let mut sidecar_os = db_path.as_os_str().to_owned();
        sidecar_os.push(suffix);
        let sidecar = PathBuf::from(sidecar_os);
        match fs::symlink_metadata(&sidecar) {
            Ok(meta) => {
                check_no_symlink(&sidecar)?;
                if !meta.is_file() || meta.len() > 0 {
                    return Err(PythonCheckpointError::UncheckpointedDatabase(format!(
                        "database has uncheckpointed sidecar {}; close Python Studio and checkpoint first",
                        sidecar.display()
                    )));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn sqlite_immutable_uri(path: &Path) -> Result<String> {
    let abs = std::path::absolute(path)?;
    // Strip Windows extended-length prefix if canonicalized, while preserving UNC paths.
    let raw = abs.to_string_lossy();
    let normalized = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    let slash_path = normalized.replace('\\', "/");
    let mut uri = String::from("file:");
    if let Some(unc) = slash_path.strip_prefix("//") {
        uri.push_str("//");
        percent_encode_path(&mut uri, unc);
    } else if slash_path.starts_with('/') {
        uri.push_str("//");
        percent_encode_path(&mut uri, &slash_path);
    } else {
        // Windows drive letter path like C:/...
        uri.push_str("///");
        percent_encode_path(&mut uri, &slash_path);
    }
    uri.push_str("?mode=ro&immutable=1");
    Ok(uri)
}

fn percent_encode_path(out: &mut String, path: &str) {
    for byte in path.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(*byte as char)
            }
            b => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

pub(crate) fn open_immutable_readonly(path: &Path) -> Result<(Connection, File)> {
    let guard = check_regular_file(path)?;
    check_sidecars_clean(path)?;
    let uri = sqlite_immutable_uri(path)?;
    let db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
    Ok((db, guard))
}

pub(crate) fn resolve_active_run(project_root: &Path) -> Result<RunSelection> {
    check_no_symlink(project_root)?;
    let root_meta = fs::symlink_metadata(project_root).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            PythonCheckpointError::InvalidInput(format!(
                "missing project root: {}",
                project_root.display()
            ))
        } else {
            PythonCheckpointError::Io(err)
        }
    })?;
    if !root_meta.is_dir() {
        return Err(PythonCheckpointError::InvalidInput(format!(
            "project root is not a directory: {}",
            project_root.display()
        )));
    }
    let runs_dir = project_root.join(".project-runs");
    // try_exists follows dangling junctions, which must never select run 1.
    if matches!(fs::symlink_metadata(&runs_dir), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        let db_path = project_root.join("project.db");
        return Ok(RunSelection {
            active_run: 1,
            main_run: 1,
            db_path,
        });
    }
    check_no_symlink(&runs_dir)?;
    if !fs::symlink_metadata(&runs_dir)?.is_dir() {
        return Err(PythonCheckpointError::InvalidCatalog(
            ".project-runs is not a directory".into(),
        ));
    }
    let catalog_path = runs_dir.join("catalog.sqlite3");
    if !catalog_path.try_exists()? {
        return Err(PythonCheckpointError::InvalidCatalog(
            ".project-runs exists without catalog.sqlite3".into(),
        ));
    }
    let (catalog, _guard) = open_immutable_readonly(&catalog_path)?;
    if !table_exists(&catalog, "runs")? {
        return Err(PythonCheckpointError::InvalidCatalog(
            "catalog.sqlite3 is missing runs table".into(),
        ));
    }
    let mut stmt = catalog.prepare("SELECT number, active, main FROM runs ORDER BY number")?;
    let mut rows = stmt.query([])?;
    let mut active_runs = Vec::new();
    let mut main_runs = Vec::new();
    let mut previous = 0;
    while let Some(row) = rows.next()? {
        let number: i64 = row.get(0)?;
        let active: i64 = row.get(1)?;
        let main: i64 = row.get(2)?;
        if number <= previous || !matches!(active, 0 | 1) || !matches!(main, 0 | 1) {
            return Err(PythonCheckpointError::InvalidCatalog(format!(
                "invalid run entry in catalog: number={number}"
            )));
        }
        previous = number;
        if active == 1 {
            active_runs.push(number);
        }
        if main == 1 {
            main_runs.push(number);
        }
    }
    if active_runs.len() != 1 || main_runs.len() != 1 {
        return Err(PythonCheckpointError::InvalidCatalog(format!(
            "catalog must have exactly 1 active and 1 main run (got {} active, {} main)",
            active_runs.len(),
            main_runs.len()
        )));
    }
    let active_run = active_runs[0];
    let main_run = main_runs[0];
    let db_path = if active_run == 1 {
        project_root.join("project.db")
    } else {
        let run_dir = runs_dir.join(format!("run-{active_run:06}"));
        check_no_symlink(&run_dir)?;
        run_dir.join("project.db")
    };
    Ok(RunSelection {
        active_run,
        main_run,
        db_path,
    })
}

pub(crate) fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name=?1",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub(crate) fn table_columns(db: &Connection, table: &str) -> Result<BTreeSet<String>> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let cols = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    Ok(cols)
}

pub(crate) fn validate_project_schema(db: &Connection) -> Result<i64> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if !(11..=12).contains(&version) {
        return Err(PythonCheckpointError::UnsupportedSchema {
            version,
            detail: if version < 11 {
                format!(
                    "legacy schema v{version} lacks modern v11/v12 script_chunks/volume_prescans checkpoints; upgrade with Python or reader-recovery first"
                )
            } else {
                format!("unknown newer schema v{version}")
            },
        });
    }
    for required in [
        "volumes",
        "volume_runs",
        "chapters",
        "active_chapters",
        "settings",
        "characters",
        "aliases",
        "spans",
        "translations",
        "glossary",
        "facts",
        "address_rules",
        "chapter_runs",
        "work",
        "script_chunks",
        "volume_prescans",
        "chapter_povs",
    ] {
        if !table_exists(db, required)? {
            return Err(PythonCheckpointError::UnsupportedSchema {
                version,
                detail: format!("missing required table or view '{required}'"),
            });
        }
    }
    let char_cols = table_columns(db, "characters")?;
    for col in ["id", "name", "public_id", "novel_id", "gender", "traits"] {
        if !char_cols.contains(col) {
            return Err(PythonCheckpointError::UnsupportedSchema {
                version,
                detail: format!("characters table missing column '{col}'"),
            });
        }
    }
    let span_cols = table_columns(db, "spans")?;
    for col in [
        "id",
        "chapter",
        "start",
        "end",
        "role",
        "character",
        "manual",
        "addressee_kind",
        "addressee",
        "addressee_manual",
        "segment_type",
        "speaker_id",
        "emotion",
        "pov_type",
        "pov_character_id",
    ] {
        if !span_cols.contains(col) {
            return Err(PythonCheckpointError::UnsupportedSchema {
                version,
                detail: format!("spans table missing column '{col}'"),
            });
        }
    }
    Ok(version)
}

pub(crate) fn check_unsupported_rerun_state(
    db: &Connection,
    active_run: i64,
    target_language: &str,
    volume_id: i64,
    chapter_id: i64,
) -> Result<Option<BlockReason>> {
    // Check if an active forced rerun (`single`, `from_phase`, `rerun_all`) holds staged checkpoints.
    let scope_keys = [
        format!("studio.production.{active_run}.{target_language}.{volume_id}.{chapter_id}"),
        format!("studio.production.{active_run}.{target_language}.{volume_id}.0"),
        format!("studio.production.{active_run}.{target_language}.0.{chapter_id}"),
        format!("studio.production.{active_run}.{target_language}.0.0"),
    ];
    for key in scope_keys {
        let raw: Option<String> = db
            .query_row("SELECT value FROM settings WHERE name=?1", [&key], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(raw) = raw.filter(|s| !s.trim().is_empty())
            && let Ok(fields) = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            && fields.len() == 5
            && let Some(mode) = fields[2].as_str()
            && mode != "continue"
        {
            return Ok(Some(BlockReason::Unsupported {
                operation: UnsupportedOperation::StagedRerun,
                detail: format!(
                    "active forced rerun production ({mode}) in settings['{key}'] is unsupported for offline Continue"
                ),
            }));
        }
    }
    if table_exists(db, "rerun_progress")? {
        let has_staged: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM rerun_progress WHERE chapter=?1 AND (version=?2 OR version=''))",
            rusqlite::params![chapter_id, target_language],
            |r| r.get(0),
        )?;
        if has_staged {
            return Ok(Some(BlockReason::Unsupported {
                operation: UnsupportedOperation::StagedRerun,
                detail: "chapter has staged checkpoints in rerun_progress (forced rerun mode is unsupported for offline Continue)".into(),
            }));
        }
    }
    Ok(None)
}
