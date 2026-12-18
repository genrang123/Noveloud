//! Safe Native project management: removal, metadata renaming, and content-based duplicate lookup.
use super::{Book, absent, active_run, check_path, read_db, setting};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

const BUSY_SQL: &str = include_str!("../../importer/src/web-copy-busy.sql");
const REMOVING_DIR: &str = ".removing";
const MAX_METADATA_CHARS: usize = 160;
const MAX_CACHE_DEPTH: usize = 16;

const SQLITE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
const AUDIO_EXTENSIONS: [&str; 8] = ["mp3", "wav", "flac", "ogg", "m4a", "opus", "aac", "json"];
const COVER_NAMES: [&str; 4] = ["cover.jpg", "cover.jpeg", "cover.png", "cover.webp"];

#[cfg(windows)]
const SHARE_NONE: u32 = 0;
#[cfg(windows)]
const SHARE_READ: u32 = windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
#[cfg(windows)]
const SHARE_READ_WRITE: u32 = windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ
    | windows_sys::Win32::Storage::FileSystem::FILE_SHARE_WRITE;
#[cfg(not(windows))]
const SHARE_NONE: u32 = 0;
#[cfg(not(windows))]
const SHARE_READ: u32 = 1;
#[cfg(not(windows))]
const SHARE_READ_WRITE: u32 = 3;

/// Safely remove an owned Noveloud Native project directly inside `library`.
///
/// Refuses to modify or delete anything if ownership cannot be proved, if the
/// project is busy or outside `library`, if any symlink/reparse point/hard link
/// is present, or if unrecognized non-project files exist inside `project`.
pub fn remove(library: &Path, project: &Path) -> Result<()> {
    let (lib_abs, proj_abs, proj_name) = checked_direct_project(library, project)?;
    let project_lock = lock_project(&proj_abs)?;
    let info = inspect_owned_project(&proj_abs, true)?;
    Book::open(&proj_abs)?;
    let plan = collect_owned_tree(&proj_abs, &info)?;
    verify_exclusive_databases(&info)?;

    let removing_dir = ensure_removing_dir(&lib_abs)?;
    let _ = sweep_stale_removals(&removing_dir);

    let tx_dir = tempfile::Builder::new()
        .prefix("tx-")
        .tempdir_in(&removing_dir)
        .context("Failed to create removal staging directory")?
        .keep();
    check_path(&tx_dir)?;

    let tx_lock = match create_tx_lock(&tx_dir) {
        Ok(lock) => lock,
        Err(err) => {
            let _ = fs::remove_dir(&tx_dir);
            let _ = fs::remove_dir(&removing_dir);
            return Err(err);
        }
    };
    if let Err(err) = write_removal_intent(&tx_dir, &info.novel_id, &proj_name) {
        drop(tx_lock);
        cleanup_unused_tx(&tx_dir, &removing_dir);
        return Err(err);
    }

    let staged = tx_dir.join("project");
    ensure!(absent(&staged)?, "Removal staging slot already occupied");

    // Release project lock immediately before the atomic directory move (required on Windows).
    drop(project_lock);
    if let Err(err) = fs::rename(&proj_abs, &staged) {
        drop(tx_lock);
        cleanup_unused_tx(&tx_dir, &removing_dir);
        return Err(err).context("Failed to move project into removal area");
    }

    // Point of no return: the project is now detached from `library` and invisible to rescans.
    let delete_result = delete_staged_project(&removing_dir, &tx_dir, &staged, &plan);
    if delete_result.is_ok() {
        let _ = fs::remove_file(tx_dir.join("intent.json"));
    }
    drop(tx_lock);
    if delete_result.is_ok() {
        let _ = fs::remove_file(tx_dir.join(".tx.lock"));
        let _ = fs::remove_dir(&tx_dir);
        let _ = fs::remove_dir(&removing_dir);
    }
    delete_result
}

/// Update `project_title` and `author` metadata for an owned Native project.
///
/// Updates all run databases and `.project-runs/catalog.sqlite3` (when present)
/// while keeping the project folder path, `novel_id`, and caches stable.
pub fn rename(library: &Path, project: &Path, title: &str, author: &str) -> Result<()> {
    let title = checked_title(title)?;
    let author = checked_author(author)?;
    let (_lib_abs, proj_abs, _proj_name) = checked_direct_project(library, project)?;
    let _lock = lock_project(&proj_abs)?;
    let info = inspect_owned_project(&proj_abs, false)?;
    Book::open(&proj_abs)?;

    let mut run_txs = Vec::with_capacity(info.runs.len());
    for run in &info.runs {
        run_txs.push(DbTx::open(&run.db_path)?);
    }
    let mut catalog_tx = match (&info.catalog, info.catalog_has_metadata) {
        (Some(path), true) => Some(DbTx::open(path)?),
        _ => None,
    };

    for tx in &run_txs {
        let db = tx.conn();
        let id = validate_owned_db(db)?;
        ensure!(id == info.novel_id, "Project identity changed");
        db.execute(
            "INSERT OR REPLACE INTO settings(name, value) VALUES ('project_title', ?)",
            [&title],
        )?;
        match &author {
            Some(value) => {
                db.execute(
                    "INSERT OR REPLACE INTO settings(name, value) VALUES ('author', ?)",
                    [value],
                )?;
                db.execute("DELETE FROM settings WHERE name = 'project_author'", [])?;
            }
            None => {
                db.execute(
                    "DELETE FROM settings WHERE name IN ('author', 'project_author')",
                    [],
                )?;
            }
        }
        check_integrity(db)?;
    }

    if let Some(tx) = &catalog_tx {
        let db = tx.conn();
        db.execute(
            "INSERT OR REPLACE INTO metadata(name, value) VALUES ('project_title', ?)",
            [&title],
        )?;
        check_integrity(db)?;
    }

    for tx in run_txs {
        tx.commit_and_close()?;
    }
    if let Some(tx) = catalog_tx.take() {
        tx.commit_and_close()?;
    }
    Ok(())
}

/// Find an existing project in `library` whose archived source matches the SHA-256 of `input`.
///
/// Matches strictly by file content (never filename) and opens project databases read-only.
pub fn duplicate(library: &Path, input: &Path) -> Result<Option<PathBuf>> {
    validate_path_syntax(input)?;
    let input_abs = std::path::absolute(input)?;
    checked_abs_ancestors(&input_abs, true)?;
    let mut file = open_checked_file(&input_abs, false, SHARE_READ, false)?;
    let digest = sha256_reader(&mut file)?;
    drop(file);

    validate_path_syntax(library)?;
    let lib_abs = std::path::absolute(library)?;
    checked_abs_ancestors(&lib_abs, false)?;
    match fs::symlink_metadata(&lib_abs) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) => {
            check_path(&lib_abs)?;
            ensure!(
                meta.is_dir(),
                "Library path is not a directory: {}",
                lib_abs.display()
            );
        }
    }

    let mut candidates = Vec::new();
    for item in fs::read_dir(&lib_abs)? {
        let entry = item?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let root = entry.path();
        let Ok(meta) = fs::symlink_metadata(&root) else {
            continue;
        };
        if !meta.is_dir() || check_path(&root).is_err() {
            continue;
        }
        candidates.push((name, root));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    for (_name, root) in candidates {
        let root_db = root.join("project.db");
        match fs::symlink_metadata(&root_db) {
            Ok(meta) if meta.is_file() && check_path(&root_db).is_ok() => (),
            _ => continue,
        }
        let Ok((run, _)) = active_run(&root) else {
            continue;
        };
        let output = run_output_dir(&root, run);
        if check_path(&output).is_err() {
            continue;
        }
        let matched = read_db(&output.join("project.db"), |db| {
            let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if !matches!(version, 8 | 11 | 12) {
                return Ok(false);
            }
            let has_col = db
                .prepare("SELECT 1 FROM pragma_table_info('volumes') WHERE name='source_sha256'")?
                .exists([])?;
            if !has_col {
                return Ok(false);
            }
            Ok(db
                .prepare("SELECT 1 FROM volumes WHERE lower(source_sha256) = ? LIMIT 1")?
                .exists([&digest])?)
        });
        if matches!(matched, Ok(true)) {
            return Ok(Some(root));
        }
    }
    Ok(None)
}

struct RunInfo {
    db_path: PathBuf,
    volume_sources: BTreeSet<String>,
}

struct OwnedProject {
    novel_id: String,
    catalog: Option<PathBuf>,
    catalog_has_metadata: bool,
    runs: Vec<RunInfo>,
    run_map: BTreeMap<i64, usize>,
}

struct RemovalPlan {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

struct DbTx {
    db: Option<Connection>,
    committed: bool,
    wal: bool,
}

impl DbTx {
    fn open(path: &Path) -> Result<Self> {
        check_single_link_writable(path)?;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
        )?;
        let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let wal = mode.eq_ignore_ascii_case("wal");
        db.execute_batch("BEGIN IMMEDIATE;")?;
        Ok(Self {
            db: Some(db),
            committed: false,
            wal,
        })
    }

    fn conn(&self) -> &Connection {
        self.db.as_ref().expect("active database connection")
    }

    fn commit_and_close(mut self) -> Result<()> {
        let db = self.db.take().expect("active database connection");
        if let Err(err) = db.execute_batch("COMMIT;") {
            let _ = db.execute_batch("ROLLBACK;");
            let _ = db.close();
            return Err(err.into());
        }
        self.committed = true;
        if self.wal {
            let (busy, log, checkpointed): (i64, i64, i64) =
                db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            if busy != 0 || checkpointed != log {
                let _ = db.close();
                bail!("Failed to checkpoint database after update");
            }
        }
        db.close().map_err(|(_, e)| e)?;
        Ok(())
    }
}

impl Drop for DbTx {
    fn drop(&mut self) {
        if let Some(db) = self.db.take() {
            if !self.committed {
                let _ = db.execute_batch("ROLLBACK;");
            }
            let _ = db.close();
        }
    }
}

fn checked_title(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(
        !trimmed.is_empty()
            && trimmed.chars().count() <= MAX_METADATA_CHARS
            && !trimmed.chars().any(char::is_control),
        "Project title must be 1 to {MAX_METADATA_CHARS} single-line characters"
    );
    Ok(trimmed.to_owned())
}

fn checked_author(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    ensure!(
        trimmed.chars().count() <= MAX_METADATA_CHARS && !trimmed.chars().any(char::is_control),
        "Author must be at most {MAX_METADATA_CHARS} single-line characters"
    );
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn validate_path_syntax(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty() && !path.components().any(|c| c == Component::ParentDir),
        "Invalid path: {}",
        path.display()
    );
    #[cfg(windows)]
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        ensure!(
            path.has_root()
                && matches!(
                    prefix.kind(),
                    Prefix::Disk(_)
                        | Prefix::VerbatimDisk(_)
                        | Prefix::UNC(_, _)
                        | Prefix::VerbatimUNC(_, _)
                ),
            "Expected a drive or UNC path: {}",
            path.display()
        );
    }
    Ok(())
}

fn checked_abs_ancestors(abs: &Path, require_all_exist: bool) -> Result<()> {
    let ancestors: Vec<&Path> = abs.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => check_path(ancestor)?,
            Err(e) if e.kind() == ErrorKind::NotFound && !require_all_exist => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn checked_abs_dir(path: &Path) -> Result<PathBuf> {
    validate_path_syntax(path)?;
    let abs = std::path::absolute(path)?;
    checked_abs_ancestors(&abs, true)?;
    let meta = fs::symlink_metadata(&abs)?;
    ensure!(meta.is_dir(), "Expected a directory: {}", abs.display());
    Ok(abs)
}

fn checked_direct_project(library: &Path, project: &Path) -> Result<(PathBuf, PathBuf, String)> {
    let lib_abs = checked_abs_dir(library)?;
    let proj_abs = checked_abs_dir(project)?;
    let name = proj_abs
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != ".." && !n.starts_with('.'))
        .context("Invalid project directory name")?
        .to_owned();
    let lib_canon = fs::canonicalize(&lib_abs)?;
    let proj_canon = fs::canonicalize(&proj_abs)?;
    ensure!(
        proj_canon != lib_canon && proj_canon.parent() == Some(lib_canon.as_path()),
        "Project is outside this library"
    );
    let resolved = lib_abs.join(&name);
    check_path(&resolved)?;
    Ok((lib_abs, resolved, name))
}

fn check_file_handle(file: &File, require_single_link: bool) -> Result<()> {
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "Expected a regular file");
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: The handle is borrowed from `file` and `info` is writable for this synchronous call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Reparse point"
        );
        if require_single_link {
            ensure!(info.nNumberOfLinks == 1, "Multiple hard links");
        }
    }
    #[cfg(unix)]
    if require_single_link {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Multiple hard links");
    }
    Ok(())
}

fn open_checked_file(
    path: &Path,
    write: bool,
    share_mode: u32,
    require_single_link: bool,
) -> Result<File> {
    check_path(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file(),
        "Expected a regular file: {}",
        path.display()
    );
    if write {
        ensure!(
            !meta.permissions().readonly(),
            "File is read-only: {}",
            path.display()
        );
    }
    let mut opts = File::options();
    opts.read(true);
    if write {
        opts.write(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.share_mode(share_mode)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(windows))]
    let _ = share_mode;
    let file = opts.open(path)?;
    check_file_handle(&file, require_single_link)?;
    Ok(file)
}

fn check_single_link_writable(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file(),
        "Expected a regular file: {}",
        path.display()
    );
    ensure!(
        !meta.permissions().readonly(),
        "File is read-only: {}",
        path.display()
    );
    let _ = open_checked_file(path, false, SHARE_READ, true)?;
    Ok(())
}

fn check_db_and_sidecars(db_path: &Path) -> Result<()> {
    check_single_link_writable(db_path)?;
    for suffix in SQLITE_SIDECARS {
        let mut name = db_path.as_os_str().to_owned();
        name.push(suffix);
        let sidecar = PathBuf::from(name);
        if !absent(&sidecar)? {
            check_single_link_writable(&sidecar)?;
        }
    }
    Ok(())
}

fn lock_project(project_root: &Path) -> Result<File> {
    let lock_path = project_root.join(".project.lock");
    let file = open_checked_file(&lock_path, true, SHARE_READ_WRITE, true)
        .context("Missing or invalid project lock")?;
    file.try_lock().context("Project is busy")?;
    Ok(file)
}

fn run_output_dir(root: &Path, run: i64) -> PathBuf {
    if run == 1 {
        root.to_owned()
    } else {
        root.join(".project-runs").join(format!("run-{run:06}"))
    }
}

fn parse_run_dir_name(name: &str) -> Option<i64> {
    let digits = name.strip_prefix("run-")?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse::<i64>().ok()?;
    (number >= 2).then_some(number)
}

fn check_no_pending_volume_ops(dir: &Path) -> Result<()> {
    ensure!(
        absent(&dir.join(".volume-delete"))?,
        "Pending volume deletion in project"
    );
    let append_dir = dir.join(".volume-append");
    if !absent(&append_dir)? {
        check_path(&append_dir)?;
        ensure!(
            fs::symlink_metadata(&append_dir)?.is_dir(),
            "Invalid .volume-append entry"
        );
        ensure!(
            fs::read_dir(&append_dir)?.next().is_none(),
            "Pending volume append in project"
        );
    }
    Ok(())
}

fn validate_owned_db(db: &Connection) -> Result<String> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(version == 12, "Unsupported project schema v{version}");
    ensure!(
        setting(db, "native_demo")?.is_none(),
        "Demo fixture is read-only"
    );
    ensure!(
        matches!(
            setting(db, "native_workspace")?.as_deref(),
            Some("import-v1" | "analysis-v1" | "web-copy-v1")
        ),
        "Project is not owned by Noveloud Native"
    );
    let novel_id = setting(db, "novel_id")?
        .filter(|s| !s.is_empty())
        .context("Missing novel identity")?;
    ensure!(
        !db.prepare(BUSY_SQL)?.exists([])?,
        "Project has an active job"
    );
    Ok(novel_id)
}

fn check_integrity(db: &Connection) -> Result<()> {
    ensure!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok",
        "SQLite integrity check failed"
    );
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "SQLite foreign key check failed"
    );
    Ok(())
}

fn read_volume_source_names(db: &Connection, run: i64) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let mut stmt = db.prepare("SELECT source_path FROM volumes WHERE source_path IS NOT NULL")?;
    let mut rows = stmt.query([])?;
    let run_prefix = format!(".project-runs/run-{run:06}/source/");
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let normalized = raw.replace('\\', "/");
        let leaf = normalized.strip_prefix("source/").or_else(|| {
            (run > 1)
                .then(|| normalized.strip_prefix(&run_prefix))
                .flatten()
        });
        if let Some(name) = leaf
            && !name.is_empty()
            && !name.contains(['/', ':', '\0'])
            && name != "."
            && name != ".."
        {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

fn inspect_owned_project(
    project_root: &Path,
    include_unregistered_runs: bool,
) -> Result<OwnedProject> {
    check_no_pending_volume_ops(project_root)?;
    let runs_dir = project_root.join(".project-runs");
    let mut run_numbers = BTreeSet::new();
    run_numbers.insert(1i64);

    let (catalog, catalog_has_metadata) = if absent(&runs_dir)? {
        (None, false)
    } else {
        check_path(&runs_dir)?;
        ensure!(
            fs::symlink_metadata(&runs_dir)?.is_dir(),
            "Invalid .project-runs entry"
        );
        let catalog_path = runs_dir.join("catalog.sqlite3");
        ensure!(!absent(&catalog_path)?, "Missing project catalog");
        check_db_and_sidecars(&catalog_path)?;
        let (catalog_runs, has_meta) = read_db(&catalog_path, |db| {
            let mut stmt = db.prepare("SELECT number, active, main FROM runs ORDER BY number")?;
            let mut rows = stmt.query([])?;
            let (mut previous, mut active_run_no, mut has_main) = (0, 0, false);
            let mut numbers = Vec::new();
            while let Some(row) = rows.next()? {
                let number: i64 = row.get(0).context("Invalid project catalog")?;
                let active: i64 = row.get(1).context("Invalid project catalog")?;
                let primary: i64 = row.get(2).context("Invalid project catalog")?;
                ensure!(
                    number > previous && matches!(active, 0 | 1) && matches!(primary, 0 | 1),
                    "Invalid project catalog"
                );
                previous = number;
                if active == 1 {
                    ensure!(active_run_no == 0, "Invalid project catalog");
                    active_run_no = number;
                }
                if primary == 1 {
                    ensure!(!has_main, "Invalid project catalog");
                    has_main = true;
                }
                numbers.push(number);
            }
            ensure!(active_run_no > 0 && has_main, "Invalid project catalog");
            let has_meta = db.table_exists(None, "metadata")?;
            Ok((numbers, has_meta))
        })?;
        for n in catalog_runs {
            run_numbers.insert(n);
        }
        if include_unregistered_runs {
            for item in fs::read_dir(&runs_dir)? {
                let entry = item?;
                let path = entry.path();
                check_path(&path)?;
                let name = entry.file_name();
                if fs::symlink_metadata(&path)?.is_dir()
                    && let Some(n) = name.to_str().and_then(parse_run_dir_name)
                {
                    run_numbers.insert(n);
                }
            }
        }
        (Some(catalog_path), has_meta)
    };

    let mut expected_novel_id: Option<String> = None;
    let mut runs = Vec::new();
    let mut run_map = BTreeMap::new();
    for number in run_numbers {
        let dir = run_output_dir(project_root, number);
        check_path(&dir)?;
        ensure!(
            fs::symlink_metadata(&dir)?.is_dir(),
            "Missing run directory: {}",
            dir.display()
        );
        if number > 1 {
            check_no_pending_volume_ops(&dir)?;
        }
        let db_path = dir.join("project.db");
        ensure!(!absent(&db_path)?, "Missing project database");
        check_db_and_sidecars(&db_path)?;
        let (novel_id, volume_sources) = read_db(&db_path, |db| {
            let id = validate_owned_db(db)?;
            let sources = read_volume_source_names(db, number)?;
            Ok((id, sources))
        })?;
        match &expected_novel_id {
            Some(prev) => ensure!(prev == &novel_id, "Project run identity mismatch"),
            None => expected_novel_id = Some(novel_id),
        }
        run_map.insert(number, runs.len());
        runs.push(RunInfo {
            db_path,
            volume_sources,
        });
    }

    Ok(OwnedProject {
        novel_id: expected_novel_id.context("Missing project database")?,
        catalog,
        catalog_has_metadata,
        runs,
        run_map,
    })
}

fn verify_exclusive_databases(info: &OwnedProject) -> Result<()> {
    if let Some(catalog) = &info.catalog {
        let _ = open_checked_file(catalog, false, SHARE_NONE, true)
            .context("Project catalog is in use")?;
    }
    for run in &info.runs {
        let _ = open_checked_file(&run.db_path, false, SHARE_NONE, true)
            .context("Project database is in use")?;
    }
    Ok(())
}

fn is_sqlite_file(name: &str, base: &str) -> bool {
    if name.eq_ignore_ascii_case(base) {
        return true;
    }
    SQLITE_SIDECARS.iter().any(|suffix| {
        name.len() == base.len() + suffix.len()
            && name.is_char_boundary(base.len())
            && name[..base.len()].eq_ignore_ascii_case(base)
            && name[base.len()..].eq_ignore_ascii_case(suffix)
    })
}

fn is_standard_source_name(name: &str) -> bool {
    if COVER_NAMES
        .iter()
        .any(|cover| name.eq_ignore_ascii_case(cover))
    {
        return true;
    }
    let (stem, ext) = match name.split_once('.') {
        Some((s, e)) => (s, Some(e)),
        None => (name, None),
    };
    if let Some(ext) = ext
        && (ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return false;
    }
    if stem == "original" {
        return true;
    }
    stem.strip_prefix("volume-")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn is_edition_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn has_allowed_extension(name: &str, allowed: &[&str]) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| allowed.iter().any(|a| ext.eq_ignore_ascii_case(a)))
}

fn push_checked_file(
    root: &Path,
    rel: PathBuf,
    plan: &mut RemovalPlan,
    already_locked: bool,
) -> Result<()> {
    let full = root.join(&rel);
    check_path(&full)?;
    let meta = fs::symlink_metadata(&full)?;
    ensure!(meta.is_file(), "Expected regular file: {}", rel.display());
    ensure!(
        !meta.permissions().readonly(),
        "File is read-only: {}",
        rel.display()
    );
    if !already_locked {
        let _ = open_checked_file(&full, false, SHARE_READ, true)?;
    }
    plan.files.push(rel);
    Ok(())
}

fn collect_owned_tree(project_root: &Path, info: &OwnedProject) -> Result<RemovalPlan> {
    let mut plan = RemovalPlan {
        files: Vec::new(),
        dirs: Vec::new(),
    };
    let run1 = &info.runs[info.run_map[&1]];
    for item in fs::read_dir(project_root)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os.to_str().context("Non-UTF8 entry inside project")?;
        let rel = PathBuf::from(&name_os);
        let full = project_root.join(&rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_file() {
            if name.eq_ignore_ascii_case(".project.lock") {
                push_checked_file(project_root, rel, &mut plan, true)?;
            } else if is_sqlite_file(name, "project.db") {
                push_checked_file(project_root, rel, &mut plan, false)?;
            } else {
                bail!("Refusing to delete unexpected file inside project: {name}");
            }
        } else if meta.is_dir() {
            match name {
                ".project-runs" => collect_project_runs_dir(project_root, &rel, info, &mut plan)?,
                "source" => {
                    collect_source_dir(project_root, &rel, &run1.volume_sources, &mut plan)?
                }
                "audio" => collect_audio_dir(project_root, &rel, &mut plan)?,
                "cache" | ".cache" => collect_cache_dir(project_root, &rel, 0, &mut plan)?,
                ".native-backups" => collect_native_backups_dir(project_root, &rel, &mut plan)?,
                ".native-version-backups" => {
                    collect_version_backups_dir(project_root, &rel, &mut plan)?;
                }
                ".volume-append" => {
                    ensure!(
                        fs::read_dir(&full)?.next().is_none(),
                        "Pending volume append in project"
                    );
                    plan.dirs.push(rel);
                }
                _ => bail!("Refusing to delete unexpected directory inside project: {name}"),
            }
        } else {
            bail!("Refusing to delete unsupported entry inside project: {name}");
        }
    }
    Ok(plan)
}

fn collect_project_runs_dir(
    root: &Path,
    rel: &Path,
    info: &OwnedProject,
    plan: &mut RemovalPlan,
) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os
            .to_str()
            .context("Non-UTF8 entry inside .project-runs")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_file() {
            ensure!(
                is_sqlite_file(name, "catalog.sqlite3"),
                "Unexpected file in .project-runs: {name}"
            );
            push_checked_file(root, child_rel, plan, false)?;
        } else if meta.is_dir() {
            let number = parse_run_dir_name(name)
                .with_context(|| format!("Unexpected directory in .project-runs: {name}"))?;
            let idx = *info
                .run_map
                .get(&number)
                .with_context(|| format!("Unverified run directory in .project-runs: {name}"))?;
            collect_run_subdir(root, &child_rel, &info.runs[idx], plan)?;
        } else {
            bail!("Unsupported entry in .project-runs: {name}");
        }
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_run_subdir(
    root: &Path,
    rel: &Path,
    run_info: &RunInfo,
    plan: &mut RemovalPlan,
) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os.to_str().context("Non-UTF8 entry inside run dir")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_file() {
            ensure!(
                is_sqlite_file(name, "project.db"),
                "Unexpected file in run directory: {name}"
            );
            push_checked_file(root, child_rel, plan, false)?;
        } else if meta.is_dir() {
            match name {
                "source" => {
                    collect_source_dir(root, &child_rel, &run_info.volume_sources, plan)?;
                }
                "audio" => collect_audio_dir(root, &child_rel, plan)?,
                "cache" | ".cache" => collect_cache_dir(root, &child_rel, 0, plan)?,
                ".volume-append" => {
                    ensure!(
                        fs::read_dir(&full)?.next().is_none(),
                        "Pending volume append in run directory"
                    );
                    plan.dirs.push(child_rel);
                }
                _ => bail!("Unexpected directory in run directory: {name}"),
            }
        } else {
            bail!("Unsupported entry in run directory: {name}");
        }
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_source_dir(
    root: &Path,
    rel: &Path,
    volume_sources: &BTreeSet<String>,
    plan: &mut RemovalPlan,
) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os.to_str().context("Non-UTF8 entry inside source/")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        ensure!(
            meta.is_file() && (is_standard_source_name(name) || volume_sources.contains(name)),
            "Unexpected entry in source/: {name}"
        );
        push_checked_file(root, child_rel, plan, false)?;
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_audio_dir(root: &Path, rel: &Path, plan: &mut RemovalPlan) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os.to_str().context("Non-UTF8 entry inside audio/")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_file() {
            ensure!(
                has_allowed_extension(name, &AUDIO_EXTENSIONS),
                "Unexpected file in audio/: {name}"
            );
            push_checked_file(root, child_rel, plan, false)?;
        } else if meta.is_dir() {
            ensure!(
                is_edition_dir_name(name),
                "Unexpected directory in audio/: {name}"
            );
            collect_audio_edition_dir(root, &child_rel, plan)?;
        } else {
            bail!("Unsupported entry in audio/: {name}");
        }
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_audio_edition_dir(root: &Path, rel: &Path, plan: &mut RemovalPlan) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os
            .to_str()
            .context("Non-UTF8 entry inside audio edition")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_file() {
            let allowed = has_allowed_extension(name, &AUDIO_EXTENSIONS)
                || has_allowed_extension(
                    name,
                    &["sqlite3", "sqlite3-wal", "sqlite3-shm", "sqlite3-journal"],
                );
            ensure!(allowed, "Unexpected file in audio edition: {name}");
            push_checked_file(root, child_rel, plan, false)?;
        } else if meta.is_dir() && name == ".previous" {
            for prev_item in fs::read_dir(&full)? {
                let prev_entry = prev_item?;
                let prev_name_os = prev_entry.file_name();
                let prev_name = prev_name_os
                    .to_str()
                    .context("Non-UTF8 entry inside .previous")?;
                let prev_rel = child_rel.join(&prev_name_os);
                let prev_full = root.join(&prev_rel);
                check_path(&prev_full)?;
                ensure!(
                    fs::symlink_metadata(&prev_full)?.is_file()
                        && has_allowed_extension(prev_name, &["mp3"]),
                    "Unexpected entry in audio/.previous: {prev_name}"
                );
                push_checked_file(root, prev_rel, plan, false)?;
            }
            plan.dirs.push(child_rel);
        } else {
            bail!("Unexpected entry in audio edition: {name}");
        }
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_native_backups_dir(root: &Path, rel: &Path, plan: &mut RemovalPlan) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os
            .to_str()
            .context("Non-UTF8 entry inside .native-backups")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        ensure!(
            fs::symlink_metadata(&full)?.is_file()
                && has_allowed_extension(name, &["sqlite3", "db", "tmp"]),
            "Unexpected entry in .native-backups: {name}"
        );
        push_checked_file(root, child_rel, plan, false)?;
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_version_backups_dir(root: &Path, rel: &Path, plan: &mut RemovalPlan) -> Result<()> {
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let name = name_os
            .to_str()
            .context("Non-UTF8 entry inside .native-version-backups")?;
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        ensure!(
            fs::symlink_metadata(&full)?.is_dir() && name.starts_with("run-"),
            "Unexpected entry in .native-version-backups: {name}"
        );
        for sub_item in fs::read_dir(&full)? {
            let sub_entry = sub_item?;
            let sub_name_os = sub_entry.file_name();
            let sub_name = sub_name_os
                .to_str()
                .context("Non-UTF8 entry inside version backup")?;
            let sub_rel = child_rel.join(&sub_name_os);
            let sub_full = root.join(&sub_rel);
            check_path(&sub_full)?;
            ensure!(
                fs::symlink_metadata(&sub_full)?.is_file()
                    && (is_sqlite_file(sub_name, "project.db")
                        || is_sqlite_file(sub_name, "catalog.sqlite3")),
                "Unexpected file in version backup: {sub_name}"
            );
            push_checked_file(root, sub_rel, plan, false)?;
        }
        plan.dirs.push(child_rel);
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn collect_cache_dir(root: &Path, rel: &Path, depth: usize, plan: &mut RemovalPlan) -> Result<()> {
    ensure!(
        depth <= MAX_CACHE_DEPTH,
        "Cache directory nested too deeply"
    );
    let dir = root.join(rel);
    for item in fs::read_dir(&dir)? {
        let entry = item?;
        let name_os = entry.file_name();
        let child_rel = rel.join(&name_os);
        let full = root.join(&child_rel);
        check_path(&full)?;
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_file() {
            push_checked_file(root, child_rel, plan, false)?;
        } else if meta.is_dir() {
            collect_cache_dir(root, &child_rel, depth + 1, plan)?;
        } else {
            bail!(
                "Unsupported entry in cache directory: {}",
                child_rel.display()
            );
        }
    }
    plan.dirs.push(rel.to_owned());
    Ok(())
}

fn ensure_removing_dir(lib_abs: &Path) -> Result<PathBuf> {
    let dir = lib_abs.join(REMOVING_DIR);
    if absent(&dir)? {
        fs::create_dir(&dir).context("Library is not writable")?;
    }
    check_path(&dir)?;
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "Invalid removal staging directory"
    );
    Ok(dir)
}

fn create_tx_lock(tx_dir: &Path) -> Result<File> {
    let path = tx_dir.join(".tx.lock");
    let mut opts = File::options();
    opts.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(SHARE_READ_WRITE);
    }
    let file = opts.open(&path)?;
    file.try_lock().context("Removal transaction busy")?;
    Ok(file)
}

fn write_removal_intent(tx_dir: &Path, novel_id: &str, project_name: &str) -> Result<()> {
    let path = tx_dir.join("intent.json");
    let payload = serde_json::json!({
        "schema": 1,
        "novel_id": novel_id,
        "project": project_name,
    });
    let mut file = File::create_new(&path)?;
    file.write_all(payload.to_string().as_bytes())?;
    file.sync_all()?;
    Ok(())
}

fn cleanup_unused_tx(tx_dir: &Path, removing_dir: &Path) {
    let _ = fs::remove_file(tx_dir.join("intent.json"));
    let _ = fs::remove_file(tx_dir.join(".tx.lock"));
    let _ = fs::remove_dir(tx_dir);
    let _ = fs::remove_dir(removing_dir);
}

fn delete_staged_project(
    removing_dir: &Path,
    tx_dir: &Path,
    staged: &Path,
    plan: &RemovalPlan,
) -> Result<()> {
    check_path(removing_dir)?;
    check_path(tx_dir)?;
    check_path(staged)?;
    ensure!(
        fs::symlink_metadata(staged)?.is_dir(),
        "Staged project is not a directory"
    );
    for rel in &plan.files {
        let path = staged.join(rel);
        for ancestor in path
            .parent()
            .into_iter()
            .flat_map(Path::ancestors)
            .take_while(|a| *a != staged)
        {
            check_path(ancestor)?;
        }
        if absent(&path)? {
            continue;
        }
        let _ = open_checked_file(&path, false, SHARE_READ, true)?;
        fs::remove_file(&path)?;
    }
    for rel in &plan.dirs {
        let dir = staged.join(rel);
        if absent(&dir)? {
            continue;
        }
        check_path(&dir)?;
        ensure!(
            fs::symlink_metadata(&dir)?.is_dir(),
            "Staged entry is not a directory"
        );
        fs::remove_dir(&dir)?;
    }
    fs::remove_dir(staged)?;
    Ok(())
}

fn sweep_stale_removals(removing_dir: &Path) -> Result<()> {
    check_path(removing_dir)?;
    for item in fs::read_dir(removing_dir)? {
        let entry = item?;
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("tx-") {
            continue;
        }
        let tx_dir = entry.path();
        if check_path(&tx_dir).is_err() || !fs::symlink_metadata(&tx_dir).is_ok_and(|m| m.is_dir())
        {
            continue;
        }
        let lock_path = tx_dir.join(".tx.lock");
        let Ok(tx_lock) = open_checked_file(&lock_path, true, SHARE_READ_WRITE, true) else {
            continue;
        };
        if tx_lock.try_lock().is_err() {
            continue;
        }
        let intent_path = tx_dir.join("intent.json");
        let Ok(intent_file) = open_checked_file(&intent_path, false, SHARE_READ, true) else {
            continue;
        };
        let Ok(intent) = serde_json::from_reader::<_, serde_json::Value>(intent_file) else {
            continue;
        };
        let Some(expected_id) = intent
            .get("novel_id")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if intent.get("schema").and_then(serde_json::Value::as_i64) != Some(1) {
            continue;
        }
        let staged = tx_dir.join("project");
        let finished = if absent(&staged).unwrap_or(false) {
            true
        } else if check_path(&staged).is_ok()
            && fs::symlink_metadata(&staged).is_ok_and(|m| m.is_dir())
            && let Ok(project_lock) = lock_project(&staged)
            && let Ok(info) = inspect_owned_project(&staged, true)
            && info.novel_id == expected_id
            && let Ok(plan) = collect_owned_tree(&staged, &info)
            && verify_exclusive_databases(&info).is_ok()
        {
            drop(project_lock);
            delete_staged_project(removing_dir, &tx_dir, &staged, &plan).is_ok()
        } else {
            false
        };
        if finished {
            let _ = fs::remove_file(&intent_path);
            drop(tx_lock);
            let _ = fs::remove_file(&lock_path);
            let _ = fs::remove_dir(&tx_dir);
        }
    }
    Ok(())
}

fn sha256_reader(mut input: impl io::Read) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
